# Myth II source port: specification

This is the map of the code. It is written for someone, human or agent, who has the source and
nothing else. Start here, then read the part you need.

The project is a Rust re-implementation of *Myth II: Soulblighter* (1.8.5), *Myth: The Fallen
Lords* (1.5), and *Myth III: The Wolf Age* (1.3.1). Its primary reference is **the original 1.8.5
engine** for Myth II, **the original TFL 1.5 engine** for TFL, and **the original 1.3.1
(FlyingFlip) engine** for Myth III. Two rules drive it:

- **Gameplay is exact.** The simulation is deterministic and makes the original's decisions in the
  original's order, down to each random draw. Films recorded by the original game replay tick for
  tick, and network games interoperate with original 1.8.5 peers.
- **Pictures and sound come from the game's own data.** Visual modernisation is allowed: filters,
  fog, water, frame rate, interface scale. Generated art is not, apart from three named exceptions.
  See [AGENTS.md](../AGENTS.md).

## Parts

Engine:
- [data-formats.md](data-formats.md): tag archives, `.256` collections, `mesh`/`geom`/`scen`/
  `unit` and the other tags, plugins, the data folder layout.
- [simulation.md](simulation.md): `mandrake-sim`. The tick loop, determinism, random numbers, units, AI,
  projectiles, game end, the SYNC checksum.
- [films.md](films.md): `mandrake-rec`. The film format, recording, replay.
- [session.md](session.md): `mandrake-session`. Game setup, saves, campaign flow, the menu state machine, metaserver session & scoring core.
- [networking.md](networking.md): `mandrake-net`. The wire protocol compatible with 1.8.5, metaserver wire protocol (Myth II, TFL, & Myth III), lobby, orders, drops, reverse-connect.
- [server.md](server.md): `mandrake-server`. The dedicated server (Myth II, TFL, Myth III, including Myth II tactical bots), dedicated-host metaserver auto-registration, standalone `mandrake-metaserver`, the WebSocket proxy & metaserver bridge, Docker.
- [tfl.md](tfl.md): `mandrake-tfl-sim`. *Myth: The Fallen Lords* and what it shares with Myth II.
- [myth3.md](myth3.md): `mandrake-m3-sim`, `mandrake-m3-render`, and `mandrake-ballistic`. *Myth III: The
  Wolf Age* (1.3.1) formats, runtime plugins/`local/` overrides, skeletal models, simulation,
  rendering, dialogs, the map/tag editor, and verification.

Client:
- [client.md](client.md): `mandrake-client`. Startup, the game switch, the main loop, input and controls,
  camera, interpolation between ticks, async asset streaming, settings files.
- [rendering.md](rendering.md): `mandrake-view` and `mandrake-render`. The wgpu passes, shaders, terrain,
  sprites, models, fog, lighting, point-light & directional sun shadows, GTAO ambient occlusion,
  water, enhanced fire, budgeted GPU upload streaming, the frame budget.
- [audio.md](audio.md): `mandrake-audio`, `mandrake-smacker`, and `mandrake-mov`. The mixer, `SoundManager`,
  3D sound, reverb, `.smk` and QuickTime `.mov` cutscenes.
- [interface.md](interface.md): `mandrake-dialogs`. The dialog boundary, the screens, how a replacement
  interface plugs in, the in-game bars.
- [web.md](web.md): `mandrake-web`. The WASM build, JS glue, browser audio and networking.
- [configuration.md](configuration.md): `mandrake-conf` and every key of every shipped settings file.

## Crates

Twenty-five crates in `crates/`, two tools in `tools/`. All are in one Cargo workspace, edition 2024,
licensed MIT OR Apache-2.0.

### Dependency graph

Only dependencies inside the workspace are shown. An arrow means "depends on".

```
mandrake-common           (none)
mandrake-math             (none)
mandrake-tag              -> mandrake-common, mandrake-math
mandrake-conf             -> mandrake-common, mandrake-tag
mandrake-rec              -> mandrake-common
mandrake-smacker          (none; dev-only: mandrake-common)
mandrake-mov              (none; dev-only: mandrake-common)
mandrake-audio            -> mandrake-common, mandrake-math, mandrake-tag
mandrake-view             -> mandrake-common, mandrake-math, mandrake-tag
mandrake-sprites          -> mandrake-common, mandrake-math, mandrake-tag, mandrake-sim, mandrake-view
mandrake-hud              -> mandrake-common, mandrake-math, mandrake-tag, mandrake-sim, mandrake-view, mandrake-sprites,
                             mandrake-session, mandrake-audio
mandrake-net              -> mandrake-common, mandrake-rec
mandrake-sim              -> mandrake-common, mandrake-math, mandrake-tag, mandrake-rec
mandrake-tfl-sim          -> mandrake-common, mandrake-math, mandrake-tag, mandrake-rec
mandrake-m3-sim           -> mandrake-common, mandrake-math, mandrake-tag, mandrake-rec
mandrake-m3-in-m2         -> mandrake-common, mandrake-tag
mandrake-session          -> mandrake-common, mandrake-tag, mandrake-rec, mandrake-net, mandrake-m3-in-m2
mandrake-render           -> mandrake-common, mandrake-tag, mandrake-view
mandrake-m3-render        -> mandrake-common, mandrake-render, mandrake-tag, mandrake-view
mandrake-m3-in-m2-render  -> mandrake-common, mandrake-m3-in-m2, mandrake-m3-render, mandrake-render, mandrake-tag, mandrake-view
mandrake-dialogs          -> mandrake-common, mandrake-math, mandrake-tag, mandrake-view, mandrake-session, mandrake-net
mandrake-launcher         -> mandrake-common, mandrake-conf, mandrake-session, mandrake-tag, mandrake-m3-in-m2
mandrake-ballistic        -> mandrake-common, mandrake-m3-in-m2, mandrake-m3-render, mandrake-render, mandrake-tag, mandrake-view
mandrake-server           -> mandrake-common, mandrake-conf, mandrake-tag, mandrake-rec, mandrake-sim, mandrake-tfl-sim, mandrake-m3-sim, mandrake-m3-in-m2, mandrake-net, mandrake-session
mandrake-reports          -> mandrake-common
mandrake-client           -> mandrake-common, mandrake-conf, mandrake-math, mandrake-tag, mandrake-rec, mandrake-session, mandrake-net,
                             mandrake-sim, mandrake-tfl-sim, mandrake-m3-sim, mandrake-m3-in-m2, mandrake-render, mandrake-m3-render,
                             mandrake-m3-in-m2-render, mandrake-view, mandrake-sprites, mandrake-hud, mandrake-audio,
                             mandrake-dialogs, mandrake-smacker, mandrake-mov
mandrake-web              -> mandrake-common, mandrake-tag, mandrake-rec, mandrake-sim, mandrake-tfl-sim (+ mandrake-client on wasm32)
m2-tag-dump               -> mandrake-common, mandrake-tag, mandrake-sim, mandrake-rec
m2-rec-dump               -> mandrake-rec
```

The graph keeps some boundaries, so keep them when you change code:

- The simulations (`mandrake-sim`, `mandrake-tfl-sim`, `mandrake-m3-sim`) have no window, GPU, audio
  or network code.
- `mandrake-session` knows only the data types of `mandrake-net`, never its sockets.
- `mandrake-view`, `mandrake-sprites`, `mandrake-hud` and `mandrake-dialogs` have no wgpu. They describe pictures as
  data, and `mandrake-render` / `mandrake-m3-render` draw them.
- `mandrake-audio` has no device. It owns the software mixer and `SoundManager`; the client opens the
  output device.
- `mandrake-smacker` and `mandrake-mov` have no runtime workspace dependencies (`mandrake-common` is
  dev-only).

### One paragraph per crate

**mandrake-common**: shared error type `M2Error`, four-character tag ids `FourCC`, simulation `Stop`
and `world` types (including the presentation `LocalRandom`), `game_options`, Mac Roman conversion
(`mac_roman`), the game-folder file system `VirtualFileSystem` with `NativeVfs` (disk) and `MemoryVfs`
(the browser; accessed via `game_vfs()` / `set_game_vfs()`), data/user folder discovery (`data_dirs`,
`user_dirs`, `legacy_config`), native desktop helpers (`desktop`: OS file/folder/message dialogs,
`open_in_os`, atomic `write_replacing`, `LaunchCommand`, `run_mandrake_blocking`,
`spawn_detached_command`, `resolve_ballistic_binary`, `BoundedTailBuffer`),
the versioned curated plugin registry schema, stock-archive filename guards, HTTPS/allowlist/SSRF
validators, and shared sidecar/cache/redirect/staging helpers (`plugin_registry`,
`plugin_fetch_io`), bounded ZIP extraction with traversal/symlink/bomb checks (`zip`:
`ZipArchiveReader`), strict `mandrake://` invite URL, room-code validation, and room API JSON
helpers (`invite_url`: `InviteTarget`, `validate_room_code`), and the opt-in
bug/crash reporting schema, PII redactor, and Proof-of-Work helpers (`report`).

**mandrake-math**: deterministic math that gives the same bits on x86, ARM and wasm.
- `Fixed16` is 16.16 fixed point.
- `Angle512` is 512 units per turn, with table-driven `sin`, `cos` and `atan2`.
- `Vec3Fixed` is a fixed-point vector.
- `BungieRng` is the original game's 32-bit linear congruential generator: `next_u16`,
  `next_range`.

**mandrake-tag**: reads and writes monolithic tag archives (`TagArchive`, `archive_writer`) and parses
the tag types:
- `MeshTag` (maps), `CollectionTag` (`.256` sprites and textures), `UnitTag`, `ObjectDefinition`,
  `ProjectileDefinition`, `SceneryTag`;
- dialogs (`DialogDefinition`), fonts, string lists, HUD layouts, detail maps (`DetailMap`, `DetailTexture`).

`tag_files`, `tagset`, and `plugin_catalog` reproduce the original search order and checksums over
`tags/` and `plugins/` (`engine_tag_files`, `TagLookup`, `scan_myth2_plugins`) and verify/stage-install
downloaded Myth II plugin archives (`verify_myth2_plugin_reader`, `install_staged_myth2_download`,
`install_staged_myth2_download_with_options`, rejecting protected stock/patch archives).
`mandrake_tag::tfl` reads and writes The Fallen Lords' `.gor` archives, `text` tags, dual-plane
landscape `.256` textures, overhead `.256` bitmaps, and version 7 `mesh` patches, and
`mandrake_tag::m3` reads and writes Myth III's `dng2` tag archives, runtime plugins (`m3::plugins`),
loose `local/` tags, tag/plugin writers (`m3::writer`), skeletal models (`skmd`), skeletal animations
(`skan`), texture stacks (`txst`), sprite sheets (`spri`), ground sprites (`grsp`), JPEGs (`jpeg`),
and lighting tags (`glli`/`loli`/`meef`).

**mandrake-conf**: pure-Rust shared configuration crate used by `mandrake-client` and
`mandrake-launcher`. Holds the compiled-in shipped templates (`DEFAULT_CONF_TOML`,
`ORIGINAL_TEMPLATE_TOML`, `MODERNRETRO_TEMPLATE_TOML`, `LEFT_HANDED_TOML`), key bindings and mouse
options (`controls`, `controls_tfl`), read-only Myth II binary preference parsers
(`myth2_input_prefs` for `preferences/input`, `myth2_net_prefs` for `preferences/networking` and
metaserver preferences with redacted credential `Debug` output), `[plugins]` settings and
TOML/JSON registry manifest parsing (`plugin_settings`: `PluginsSettings`,
`parse_plugin_registry_manifest`), re-exported `mandrake://` invite URL and room-code helpers
(`invite_url`: `InviteTarget`, `validate_room_code`), typed preset/preference state (`preferences`), and
format-preserving TOML slicing and patching (`toml_patch`: `PRESET_KEYS`, `SOUND_PRESET_KEYS`,
`M3_DISPLAY_PRESET_KEYS`, `ExperimentalConfig`, `with_values`, `with_new_look_keys`). See
[configuration.md](configuration.md).

**mandrake-rec**: films (`.m2rec`/recordings) and saved games.
- `Recording` holds a `RecordingHeader` (map, seed, plugins, players, teams, game options) and the
  commands by tick (`CommandPacket`, `CommandType`, `CommandPayload`).
- `writer::Recorder` writes films, and `writer::sync_command` builds SYNC commands.
- `saved_game::SavedGame` reads and writes saves.
- `tfl::TflRecording` handles TFL films.
- `m3::M3Recording` handles Myth III films and saves (320x240 ARGB thumbnail, 0x68-byte veteran
  initializers, and Myth III command decoding).

**mandrake-sim**: the deterministic Myth II simulation, a port of the original engine's rules: movement
and pathfinding, combat, projectiles, explosions, AI, formations, all 62/62 Myth II 1.8.5 registered
map-action procedures and `tuni`/`ctrl` parameters, scoring, statistics, the game's end, saves.
- `Simulation` is the whole game state. It is built with `from_film`, `from_recording`,
  `solo_game` or `command_line_game`.
- `Simulation::step_with_commands` runs one tick and returns a `TickStateHash`.
- Local input enters through the `queue_local_*` functions.

There is no window or GPU. See [simulation.md](simulation.md).

**mandrake-tfl-sim**: the rules of *Myth: The Fallen Lords* 1.5, beside `mandrake-sim` (`TflSim`, `TflRng`).
It shares only pure types with Myth II. Where it doesn't model something, it returns a `Stop`
instead of guessing. See [tfl.md](tfl.md).

**mandrake-m3-sim**: the deterministic simulation of *Myth III: The Wolf Age* 1.3.1, beside
`mandrake-sim` and `mandrake-tfl-sim` (`M3Sim`, `M3Rng`). It handles skeletal animation stepping,
movement, pathfinding, formations, combat, projectiles, fire, map actions, and SYNC verification,
and exports frame snapshots (`M3SimSnapshot`) to the client. See [myth3.md](myth3.md).

**mandrake-m3-in-m2**: pure-headless support crate for the opt-in experimental
`[experimental] m3_maps_in_myth2 = false` option (`discovery`, `catalog`, `patch`, `balance`,
`virtual_plugin`, `importer`, `authoring`). Translates Myth III multiplayer map tags into
deterministic Myth II mesh/marker state without touching `mandrake-sim`; inactive unless explicitly
enabled.

**mandrake-session**: the menus and pregame screens as a state machine with no window, GPU or sim.
- `Session::act(Action)`, `game_event(GameEvent)`, `take_requests()` and `screen()`.
- The front-end boundary trait `FrontEnd`.
- `Catalog` (campaigns and levels), `Progress`, the film and save folders, network flow
  (`NetRequest`/`NetEvent`), missing-plugin resolution and confirmation modal flow (`plugin_fetch`),
  experimental Myth III mapsets in Myth II (`m3_in_m2`), metaserver session state
  (`metaserver::MetaserverSession`), shared metaserver scoring and recording-upload builders
  (`metaserver_scoring`), and chat dot commands.
- `tfl::TflSession` for The Fallen Lords, and `Session::new_m3` / `m3::M3Game` for Myth III.

**mandrake-net**: TCP/IP multiplayer compatible with the original 1.8.5 wire protocol (including
1.8.2+ mid-game join in `midgame` and cooperative network saves in `netsave`), plus TFL
(`tfl`, including `--tfl-15-wire` / `TflWireMode::Stock15`), Myth III (`m3`), and the Myth II / TFL /
Myth III metaserver protocol (`metaserver/{wire,crypto,client}`). The protocol is written as socket-free state machines:
- joiner: `topology::Topology` + `client::Client` = `endpoint::joiner::Joiner`;
- host: `server::Server` + `topology::HostTopology` = `endpoint::host::Host`.

Sockets live only in `transport`, `endpoint::Endpoint` (including metaserver joins
`join_over_metaserver_as` and reverse-connect proxy peers `accept_outbound_peer`), and the native
TCP side of opt-in `M2PT` peer plugin transfer (`plugin_transfer/{wire,demux,host,client}`). `wire::Message`
is the framing, `game_description::GameDescription` the game, `metaserver::is_private_or_special_ip`
the shared SSRF/private-IP guard, and `lan` the LAN list. See [networking.md](networking.md).

**mandrake-view**: the GPU-free half of drawing. It holds the camera and the original observer motion
(`camera`, `ObserverController`), the CPU-shaded landscape texels (`landscape`), sprite quads, view
selection and the original draw order (`billboard`), selection frames and bars (`selection`), view
regions, water behaviour (`media`), model surface rules and model geometry
(`model::build_model_geometry`, which the GPU renderer turns into buffers), the `InterfacePicture` data that
dialogs produce, and Myth III's GPU-free skeletal skinning, lighting, terrain, water, and ground
sprite scatter (`mandrake_view::m3`). See [rendering.md](rendering.md) and [myth3.md](myth3.md).

**mandrake-sprites**: Myth II's world sprites without a GPU, the part of the client's sprite pipeline
that the wgpu client and the Apollo V4 port (`amiga/`) share. It depends on the sim, which
`mandrake-view` must not. It is being filled from `mandrake-client` in stages (see
`amiga/PLAN.md`); so far it holds water and media behaviour for sprites (`media`) and team colours
(`team_colours`), the drawn-object data (`drawn`), interpolation between ticks (`object_history`),
sequence bounds (`object_bounds`), unit animation (`unit_anim`), sprite shadows (`shadowgen`), view
choice (`views`), team visibility with the minimap's blips (`visibility`) and sprite decoding
(`decode`: collections to images and frame tables, team colours, HD substitutes), scenery visuals
(`scenery`), the map's model keys and marker placement (`models`), particles, move markers, the projectile-effects log (`projfx_log`), corpses, object
sprites, local projectiles, lightning, mesh effects, object shadows, fire classification, the
drawing rules (`rules`) and the sprite set itself (`sprite_manager`: `SpriteSet` and `SpriteManager`,
which holds its atlases as `dyn SpriteAtlas`; the client's `ClientSpriteManager` wraps it with the
uploaded textures and the world-view cache), the world view's data (`world_view`), the interface
state, unit billboards and overlays, the view-region test (`region`) and the sprite order
(`frame::finish_sprites_into`), and the drawn world read from the sim once a frame (`drawn_world`,
with its per-tick cache). The client re-exports
its modules under their old paths.

**mandrake-hud**: Myth II's in-game interface without a GPU, shared by the wgpu client and the
Apollo V4 port: the status and control bars (`hud`, `command_bar`), the console lines and
subtitles (`console`), the score table (`scores`), the key-binding table (`key_bindings`), the
selected units' status (`unit_info`), the game-speed popup (`game_speed`), the overhead map
(`minimap`), the map's sounds (`map_sound`, played on any `mandrake_audio::AudioDevice`) and the
menus' music and narration (`menu_sound`, on any `menu_sound::MenuAudio`), and the end of a map
(`carnage_report`: the fade, the printed report and the debriefing's model). It draws into 32-bit bitmaps; the client uploads them to the GPU, the V4 port blends
them on the CPU. See [interface.md](interface.md).

**mandrake-render**: the wgpu renderer.
- Renderers: `TerrainRenderer`, `ModelRenderer`, `BillboardRenderer`, `OverlayRenderer`, `FireShading`
  (`--fire enhanced` HDR fire, explosions, color-preserving bloom, embers, and ripples),
  `point_shadow` (shared 4-face point-light shadow atlas for up to 6 shadowed lights),
  `sun_shadow` (camera-fitted orthographic directional sun shadow map with 24-tap PCSS, falling back
  to 9-tap contact PCF when softness is `0`), and
  `gtao` (`GtaoPass`, half-resolution depth-only ambient occlusion).
- Interface and targets: `InterfaceScaler`, `InterfacePresenter`, `ScreenFade`, `SceneScaleTarget`,
  `GrowableGpuBuffer` and `OffscreenTarget` (`gpu_buf`), plus `upload_budget` (`BudgetedUploadQueue`,
  `UploadPriority`, `UploadBudgetConfig`, `StreamingStats`) for budgeted per-frame streaming uploads.
- Shared data: the uniform block `SceneUniforms` (up to `MAX_LIGHTS = 16` point lights, including
  subtractive negative-intensity lights), the WGSL shaders in `shaders/`, and the water renderer
  (`water::WaterShading`: lightweight `--water low` tier `WaterQuality::Low`, plus `--water enhanced`
  with choppy `128x128` GPU Stockham FFT cascades, prevailing calm-breeze travel, hybrid
  shore-concentric waves and configurable fetch/depth-gated 3D Gerstner open-water swells,
  half-resolution hybrid SSR + fast heightfield reflections, dual-path volume scattering +
  precomputed slope-divergence caustics, channel flow advection, velocity-dipole Kelvin wakes, and
  stochastic surf/wake/whitecap foam, with `update_settings` and `requires_rebuild_for` for live
  parameter editing without reallocating FFT textures).

It re-exports `mandrake-view`'s modules. See [rendering.md](rendering.md).

**mandrake-m3-render**: Myth III's wgpu rendering passes and WGSL shaders (`shaders/m3_*.wgsl`),
built on `mandrake-common`, `mandrake-render`, `mandrake-tag`, and `mandrake-view`, and shared by both
`mandrake-client` and `mandrake-ballistic`:
- `M3ModelRenderer` (skinned 3D skeletal models with global + local lighting),
- `M3ShadowMapRenderer` (directional shadow map and terrain shadow receiver) and
  `M3PointShadowRenderer` (local point-light shadow atlas),
- `M3DetailRenderer` (multi-layer terrain detail blending, including staged per-layer streaming),
- `M3WaterRenderer` (multi-layer scrolling/wobbling water),
- `M3EnhancedFireRenderer` (`--fire enhanced` HDR ground fire, volumetric flames/explosions, sparks, and bloom),
- `M3LightningRenderer`, `M3SelectionRenderer`, `M3GroundMarkerRenderer`, `M3TerrainStainSurface`,
  `skmd_assets`, `textures`, `lpgr`, and `tree_sway`.

See [myth3.md](myth3.md).

**mandrake-m3-in-m2-render**: GPU rendering bridge (`gpu`, `visuals`) for the off-by-default
experimental `[experimental] m3_maps_in_myth2 = false` option, compositing Myth III terrain,
skeletal scenery, and water passes inside the Myth II render pipeline when enabled.

**mandrake-audio**: the software mixer and original sound manager.
- `SharedAudio` is the mixer handle; eight engine channels match the original's channel model.
- `SoundManager` (`sound_manager`, `SoundChannelBackend`, `SoundRules`) implements the original
  channel allocation, ambient sources, and 3D distance/volume rules.
- 3D panning, optional binaural HRTF headphone spatialization (`hrtf/{mod,kemar,convolver}`), and Doppler as the
  original's 3D device does them, and a reverb with the original's 26 presets (`REVERB_PRESETS`).
- MP3 decoding (`mp3::decode_mp3_file`, `decode_mp3_bytes`, `Mp3Stream`) for Myth III music and
  narration.

There is no device and no I/O. See [audio.md](audio.md).

**mandrake-smacker**: a pure-Rust Smacker video decoder (SMK2/SMK4) with no runtime workspace
dependencies (`mandrake-common` is dev-only), for Myth II and TFL cutscenes: `Smacker`, `Decoder`,
`Frame`, audio chunks. See [audio.md](audio.md#cutscenes).

**mandrake-mov**: a pure-Rust QuickTime `.mov` / ISO-BMFF cutscene decoder with no runtime workspace
dependencies (`mandrake-common` is dev-only), for Myth III and Myth II `.mov` cutscenes: `Mov`,
`MovHeader`, `MovDecoder`, `container::MovContainer`, `mp4v::VideoDecoder` (MPEG-4 Part 2 Simple
Profile), and `aac::AudioDecoder` (AAC-LC and PCM). See [audio.md](audio.md#cutscenes).

**mandrake-dialogs**: the original game's dialogs.
- `EngineDialogs` implements `mandrake_session::FrontEnd`. It is built from the game's dialog tags and
  drawn in software, including Myth II metaserver rooms, modals, and server selection (`screens/metaserver/`).
- Dialogs, controls and screens: `core::Dialog`, `DialogStack`, `controls`, `screens`.
- `tfl::TflDialogs` for The Fallen Lords (including TFL multiplayer & metaserver dialogs in `tfl/`),
  and `m3::M3Dialogs` (also implementing `FrontEnd`) for Myth III (including M3 multiplayer,
  PlayMyth metaserver sign-in/room/modals in `m3/metaserver.rs`, lobby, options, unit trading, and
  postgame).

See [interface.md](interface.md).

**mandrake-client**: the game: window, input, camera, the per-frame build of what is drawn (unified
around `Myth2RenderRig` for Myth II), progressive async asset streaming
(`asset_stream/{mod,detail,hd_sprites,m3}`) with budgeted GPU uploads, HUD, `Shift+Backquote` (`~`) /
`F8` drop-down settings console (`dev_console`), `F10` Film Theater replay HUD (`replay_hud`), sound,
cutscenes, films, saves, persistent multiplayer profile (`net_profile.toml` with first-run Myth II
`preferences/` import), unified plugin preset sidecars and `--check-preset` validation
(`conf/presets.rs`), missing-plugin registry & `M2PT` peer auto-fetch (`plugin_fetch/{mod,http,resolve,install,wasm,console}`),
and network/metaserver play, around one simulation. It is a library
(`mandrake_client::run`) with a native binary, `mandrake`. See [client.md](client.md).

**mandrake-launcher**: the native `eframe`/`egui` pre-game launcher (`mandrake-launcher` binary) for
choosing the game (Myth II, TFL, Myth III), configuring data folders, switching visual/audio presets
(including Night Brightness) and per-map overrides, editing controls (`mandrake-conf`) including
import of Myth II keybindings and control options from `preferences/input`, managing
plugins/profiles/installers (`plugins_tab/`, `mod_install`), syncing community plugin presets and
inspecting active sidecars (`presets_sync`), managing the TFL sprite interpolation cache
(`tfl_sprite_cache`), checking and installing SHA-256 verified GitHub Releases updates (`updater`),
reviewing and submitting opt-in bug/crash reports (`bug_report`, dev-depends on `mandrake-reports`
for end-to-end tests), registering per-user `mandrake://` invite URI handlers (`uri_register`), browsing live Bagrada
Metaserver API v1 multi-title rooms, device-code account linking, room chat/whispers, and companion-mode
direct Myth II / TFL / Myth III room & game launching (`bagrada_api/`, `app/bagrada_tab.rs`),
hosting and joining local dedicated servers via the dedicated Server tab and Join Server action
(`server_host`, `app/server_tab.rs`),
opening `mandrake-ballistic` (Myth II Studio / Preset Studio & Myth III Editor), and launching
`mandrake` (including one-off `Join Invite...` multiplayer invite resolution and `Replay Film...`
saved-film quick-launching without modifying persistent `extra_args`).

**mandrake-ballistic**: the native `eframe`/`egui` + `wgpu` Myth III and Myth II map, preset, and tag
editor (`mandrake-ballistic` binary, `--game myth2|myth3`). Shares `mandrake-m3-render` for its Myth III
3D viewport (interactive terrain, marker, and map-action editing, Colormap Painting, GLLI Lightmap
Baking, Gameplay Tag Editors, Map Linter, `txst` texture-stack editors, map image importers, undo/redo,
and `.tag` plugins) and reuses `mandrake-render` (`TerrainRenderer`, `ModelRenderer`, `SunShadowMap`,
`WaterShading`, `GtaoPass`, `SceneUniforms`) for its Myth II Studio mode
(`m2_studio/{catalog,linter,preset/*,scene/*,tag_editor/*}`, `app/m2_workspace/*`): Myth II archive
& plugin catalog browsing (`M2Catalog`), lossless tag editors with undo/redo (`mesh`, `mons`, `unit`,
`proj`, `obje`, `scen`), `.tag` plugin building, Myth II Map Linter, and a live WYSIWYG `*.preset.toml`
Studio for tuning sun/shadows, night ambience, height fog, enhanced water, and GTAO with strict
validation and one-click `mandrake --play` launch. See [myth3.md](myth3.md).

**mandrake-web**: the browser build, a `cdylib` with `wasm-bindgen` exports. `add_game_file` loads files,
`start_game` starts the game, and `set_audio_rate`/`mix_audio` run audio. Supports Myth II and TFL
(including WebSocket metaserver rooms and game join). JS glue lives in `js/`.
It runs `mandrake-client` unchanged. See [web.md](web.md).

**mandrake-server**: the dedicated server, WebSocket proxy, standalone metaserver, and headless bot arena.
- `mandrake-server` binary: a headless host for Myth II, TFL, or Myth III whose own player only
  observes. Runs its own sim from stamped commands, writes one film per game, supports Myth II
  tactical bot seats controlled from the lobby with `.bot <num> (easy/normal/hard)` (`bot`), can auto-register
  Myth II and Myth III lobbies with a metaserver (`metaserver_host`), and optionally manages an
  on-demand multi-room pool (`rooms/{mod,backend,control}`: `RoomManager`, per-IP creation rate limits,
  idle/empty room reaping, loopback control API).
- `mandrake-bot-arena` binary: multi-threaded headless Myth II bot self-play benchmark (`bench`),
  `.m2rec` behavioral-cloning policy trainer (`imitate`), human-anchored self-play policy refiner
  (`refine-policy`), and evolutionary parameter trainer (`train`) built on `bot::{arena, imitation, policy}`.
- `mandrake-metaserver` binary: standalone Myth II / TFL / Myth III metaserver (login + room servers, chat,
  buddy/order lists, game hosting & reverse-connect proxy coordination, scoring, and film uploads).
- `mandrake-ws-proxy` binary (`proxy/{mod,config,rooms_bridge,session}` + shared `http`): carries
  browsers' WebSockets to the server over TCP, provides an allowlist-only WebSocket metaserver bridge
  (`/metaserver-ws`), serves `/join/<room>` / `/api/rooms/<room>` and `/?room=<room>` /
  `/myth2-ws?room=<room>` strictly via the loopback room control API, serves active verified
  third-party room plugins over `/plugins/<8-hex>` and `/api/plugins/<8-hex>` when enabled, and
  serves the web client and, optionally, game data.
- `mandrake-ws-tunnel` binary: a test tunnel.

Docker setup in `docker/`. See [server.md](server.md).

**mandrake-reports**: the standalone, hardened HTTP/1.1 bug- and crash-report ingest service
(`mandrake-reports` binary). Validates bounded submissions and Proof-of-Work challenges, enforces
per-IP/global rate limits and storage quotas, and writes reports atomically with mode `0600`.
Isolated Docker setup in `docker/reports/`.

**tools/m2-tag-dump**: a command-line inspector and authoring tool for tag archives. It lists tags
(`--info`, `-t`, `-n`), extracts tags (`-e`, `dump-raw`), inspects tag types or writes reports
(`inspect-mesh` for both Myth II v11 and TFL v7 meshes, `inspect-unit`, `inspect-coll`, `export-obj`,
`media-report`, `lighting-report`, `map-actions`), and supports TFL `.gor` / `.256` / v7 `mesh`
round-trip authoring (`export-tfl-landscape`, `import-tfl-landscape`, `export-tfl-overhead`,
`import-tfl-overhead`, `patch-tfl-mesh`, `pack-gor`). `--help` lists all subcommands.

**tools/m2-rec-dump**: prints a film as JSON, `m2-rec-dump FILM > film.json`. The output holds the
header, a command summary, and the commands by tick.

## The tick and frame model

```
wall clock ──► 30 Hz input polls ──► game ticks (speed x polls) ──► Simulation::step_with_commands
                     │                                                   │
                     │ orders stamped one tick ahead                     │ object history kept before each tick
                     ▼                                                   ▼
               camera, selection                       frame: fraction f in [0,1] since the last tick
                                                        draw = lerp(history, live, f)  at up to 240 fps
```

- **The simulation runs in ticks of 1/30 s.** Its whole state advances only in
  `Simulation::step_with_commands`. Inputs are the commands stamped for that tick, from the local
  player, a film or the network. The sim uses fixed point, integer world units (512 per cell) and
  `BungieRng`, and never reads the clock or the frame.
- **Input is polled at 30 Hz, from the wall clock.** At normal speed one poll is one tick. The game
  speed (F1/F2, from stopped up to 64x) changes how many ticks run per poll. A network game's ticks
  are gated by the host's stamps.
- **Frames are independent of ticks.** Each frame computes the fraction of a tick that has passed.
  Units and projectiles are drawn between their state before the last tick and their live state,
  and the camera is drawn between its last two polls. The interpolation lives entirely in the
  client, so the sim never sees it. The project's frame budget is 4 ms (240 fps).
- **SYNC.** Periodically the host stamps a SYNC command that carries its random seed and tick. Every
  peer, and every film replay, compares that against its own state. A mismatch means the
  simulation diverged from the original engine's, and the sim records it (`Simulation::out_of_sync`).
  Replaying the original game's films to their end with no SYNC mismatch is the main proof of
  correctness. See [simulation.md](simulation.md).

## Glossary

| Term | Meaning |
|---|---|
| **tag** | A typed resource in the original's data, identified by a four-character type and id (`FourCC`), for example `mesh` `cr01` |
| **tag archive** | A file of many tags: `tags/small install`, `large install`, a plugin |
| **plugin** | An add-on archive in `plugins/` (maps, patches, interface art). A film or game names the plugins it needs |
| **`.256` / collection** | A sprite or texture collection (8-bit art with shading tables) |
| **mesh** | A map: landscape, objects, map actions. Its id names the map (`cr01` is Salvation) |
| **media** | Water or other liquid on a map. `mandrake_sprites::media` and `mandrake_view::media` are about water, not multimedia |
| **film / recording** | A recorded game: the header plus every command by tick. Replaying it re-simulates the game |
| **tick** | One 1/30 s step of the simulation |
| **poll** | One 30 Hz read of the input. With game speed, polls and ticks differ |
| **command / order** | A player's input as the sim sees it (move, attack, special), stamped for a tick |
| **SYNC** | A periodic command that carries the host's random state, used to detect divergence |
| **observer** | The original game's camera: a ground point with facing, zoom and pitch |
| **category 2 / 4** | The original engine's render categories: landscape-coplanar model polygons, and water reflections |
| **billboard** | A camera-facing sprite quad (units, scenery, effects) |
| **session** | The menu-and-campaign state machine (`mandrake_session::Session`) |
| **front end** | Whatever implements `FrontEnd` and draws the session's screens. The original dialogs are one |
| **dialog** | One of the original game's dialog resources (`bina` + `ditl` tags) |
| **TFL** | *Myth: The Fallen Lords*, the first game, supported in the same client |
| **Myth III / M3** | *Myth III: The Wolf Age* (1.3.1 / FlyingFlip), supported in the same client with skeletal 3D models |
| **`skmd` / `skan` / `txst`** | Myth III's skeletal model, skeletal animation, and texture stack tag groups |
| **veterans** | Units carried from one level or network game to the next |
| **mode 1 / mode 2** | Network game vs solo game, in the original engine's terms |
