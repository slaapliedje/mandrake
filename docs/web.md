# The web client (mandrake-web)

The browser runs **the same game as the native client**. `mandrake-client` is a library (`mandrake_client::run`),
and `mandrake-web` is a thin `cdylib` that exposes it to JavaScript through `wasm-bindgen`. The page
loads the game files into an in-memory file system, then calls `start_game` with a command line, and
from there the code path is the native one: `Args` is parsed by clap, then `mandrake_client::run`, then
the winit `Shell` and `Myth2Scene`, with wgpu on WebGPU.

## Build

```bash
cargo build --release --target wasm32-unknown-unknown -p mandrake-web --lib
wasm-bindgen --target web --out-dir OUT/pkg target/wasm32-unknown-unknown/release/mandrake_web.wasm
cp crates/mandrake-web/js/*.js OUT/js/
cp scripts/web/client.html OUT/index.html && cp scripts/web/client.js OUT/
```

- `wasm-bindgen-cli` must be **exactly** the version of the `wasm-bindgen` crate in `Cargo.lock`.
  The Nix shell pins the matching one, and `docker/Dockerfile` pins it with `ARG WASM_BINDGEN`.
- `wasm-opt -O2` from binaryen is optional and shrinks the module by about a quarter. The Docker
  build runs it with an explicit feature list, and it also writes `.br` and `.gz` copies that the
  site serves when a browser accepts them.
- `crates/mandrake-web/build.rs` stamps `M2_WEB_REVISION` and `M2_WEB_REVISION_DATE` from git, or from the
  `M2_REVISION`/`M2_REVISION_DATE` environment variables, which the Docker build passes in.
  `client_version()` returns them, and the landing page shows them in its footer.
- `cargo build -p mandrake-web` (native) also builds. It runs the shared film-replay code and the
  `examples/film_bench.rs` benchmark: `cargo run --release -p mandrake-web --example film_bench --
  FILM.m2rec [GAME_DIR]`.

## Rust side

`crates/mandrake-web/src/`:

- `client.rs` (wasm32 only) is the real game's exports:
  - `add_game_file(path, bytes)` puts a file into the `mandrake_common::MemoryVfs` that is registered as
    the game's file system (`mandrake_common::set_game_vfs`). Every read of game data in the client goes
    through `crates/mandrake-client/src/game_files.rs`, which uses `mandrake_common::game_vfs()`, so native code
    and web code read files the same way.
  - `film_plugin_names(film)` and `engine_tag_set(tags, plugin_names, plugin_heads, film_plugins,
    metaserver_preference)` let the page work out which tag and plugin files a run needs before
    downloading them. This is the same search order as `mandrake_tag::tag_files`.
  - `start_game(words)` calls `mandrake_client::web::start`, which installs a panic hook and parses the
    words as the command line, then calls `crate::run`.
  - `set_audio_rate(rate)` and `mix_audio(out) -> bool` are the audio pump (see below).
  - `net_player_name(conf)`, `net_player_colors(conf)`, `set_net_player(name, colors, conf)`,
    `tfl_net_player_name(conf)`, `tfl_net_player_colors(conf)`, `set_tfl_net_player(name, colors,
    conf)`, and `install_conf(name, shipped)` read and write the `[net]` and `[net.tfl]` tables of
    `net_profile.toml` (falling back to legacy `mandrake.toml` entries and migrating them on
    `install_conf`), so the landing page and the game's player dialog share them.
  - `report.rs` and `mandrake_client::web::{report_context_json, last_recording_bytes,
    notify_sim_stop}` expose opt-in redacted bug/crash report context and last-recording snapshots
    to the page's `globalThis.m2Report` hook.
  - `client_version()`.
- `film_replay.rs` and `film_bench.rs` hold a headless film replay (`film_replay::replay`,
  `film_plugins`, `order_tag_files`) shared by the native example and a wasm `FilmBench`. Use them
  to compare sim speed between native code and wasm.
- `lib.rs` has `init_web_client()` and `WebClient`. This is an older demo API (`WebEntity`
  stand-ins, its own `SharedAudio`) that **the game doesn't use**. Its method names
  `set_audio_sample_rate` and `mix_audio` are what `mandrake-web-audio.js` calls, and the page bridges
  them to the free functions with a small shim object.

`crates/mandrake-client/src/web.rs` is the client's browser module (`#[cfg(target_arch = "wasm32")]`):
`start`, `console` (the client's `println!`/`eprintln!` are redefined in `lib.rs` to log to the
console), `net_player`, `set_net_player`, `tfl_net_player`, `set_tfl_net_player`, `site_origin`,
`Connecting` (standard and metaserver WebSocket joins for Myth II and TFL), `net_ws::Socket`
(chunking WebSocket writes at `MAX_WS_WRITE_CHUNK = 16_384` bytes), and the return to the landing
page when the game quits. Other `cfg(target_arch = "wasm32")` branches in the client:

- `clock.rs` uses `web-time`'s `Instant`, because `std::time` panics on wasm32.
- `config_store.rs` stores each settings file as a `localStorage` entry named by its path under
  `user_dirs::WEB_CONFIG_BASE` (`/config`). Settings therefore persist per browser.
- `app/shell.rs`: the winit window draws into the page's `<canvas id="myth2">`, and the app is
  started with `spawn_app`. The GPU arrives asynchronously, which is why `GameScene::on_gpu` takes
  `late`.
- `window_surface.rs` chooses `wgpu::Backends::BROWSER_WEBGPU`. The world is drawn into an sRGB
  view even where the canvas format is not sRGB (`SurfaceFormats`). GPU resources call explicit
  WebGPU `.destroy()` on drop and resize, and `MediaScatterGpu` defers retiring replaced storage
  buffers across frames with explicit size checks so browsers such as Firefox do not hit
  invalid-buffer hazards.
- `audio_out.rs` has no cpal. A thread-local mixer is fed by the page.

## JavaScript glue (`crates/mandrake-web/js/`)

| File | What it does |
|---|---|
| `mandrake-web-audio.js` | `M2WebAudio.attach(client, {workletUrl})`: creates an `AudioContext`, gives its sample rate to the game, then pumps `mix_audio` every 10 ms in 128-frame blocks and keeps about 2048 frames queued in the worklet. It falls back to a `ScriptProcessorNode`. The context is resumed on the first pointer or key event. |
| `mandrake-audio-worklet.js` | `"m2-mixer-output"` worklet: plays the posted blocks and reports what it consumed. All mixing happens in wasm on the main thread. |
| `mandrake-net-ws.js` | `installNet()` sets `globalThis.m2Net` (`open`, `state`, `take`, `send`, `close`, `url`, `why`), enforcing same-origin WebSocket targets (`wss:` on https) on public origins while permitting cross-port localhost URLs during local development. Also exports `sanitizeMetaserverParam` and `sanitizeExtraArgs`. |
| `mandrake-report.js` | `installReporter(...)`: opt-in redacted bug/crash report UI (`globalThis.m2Report`), Proof-of-Work solver, offline bundle download, and `mandrake-reports` submission hook. |
| `mandrake-touch.js` | `installTouchControls(...)`: optional mobile/tablet touch-controls shell overlay (auto-enabled on coarse pointers, overridden with `?touch=1`/`?touch=0`). Maps single-finger tap/drag to left (`Sel`) or right (`Ord`) mouse events, two-finger drag to camera pan (`W`/`S`/`Z`/`X`), and two-finger pinch to zoom (`WheelEvent`), with edge buttons for `Q`/`E` orbit, `Shift`, `T` (`Spec`), `Ctrl` (`Atk`), `Space` (`Stop`), and `G` (`Guard`). |

The page itself is `scripts/web/client.html` and `scripts/web/client.js`. It is the landing page:
a display preset, the player's name and colours, a **Multiplayer AI Bots** tip banner on the Myth II
landing page (hidden in TFL mode) showing `.bot <num>` lobby chat usage, an optional **Private
Room** row when multi-room mode is enabled, then Play. When `GET /healthz` reports `"rooms": true`
(or `?room=CODE` is in the URL for Myth II), the landing card reveals `#room-box` with a room-code
field (`^[a-zA-Z0-9_-]{3,24}$` or blank for public `lobby`), a **Random** generator, a **Copy Invite
Link** button (`<origin>/join/<room>` that also selects that room for Play), and a live invite URL
preview; single-room deployments leave it hidden. The `/join/<room>` invite page served by
`mandrake-ws-proxy` likewise includes a **Multiplayer AI Bots** `.bot <num>` banner. The page then:

1. Finds the data. If the site serves data, it uses `GET /game/list` and fetches the needed files,
   caching them in the browser's OPFS by version, so a second visit downloads nothing. Otherwise
   (or with `?own`) it uses the player's own Myth II folder from a directory picker, copied into
   OPFS.
2. Calls `add_game_file('/game/' + path, bytes)` for each file.
3. Starts audio, then calls `start_game(['--archive', '/game/tags/small install', ...preset])`.

The presets fetch the shipped `mandrake.original.toml` and `mandrake.modernretro.toml` templates,
register them via `install_conf(name, text)`, and pass `['--conf', name]` to `start_game`:

- **Original** (`mandrake.original.toml`): original OpenGL/software parity settings (`sampling = "linear"`, `ao = "off"`, etc.).
- **Retro-modern** (`mandrake.modernretro.toml`): modernized filters, real-time lighting, height fog, and scaled UI (`ao = "off"` by default; pass `?args=--ao low` to opt in to GTAO).

The query string can override the defaults:
`?play=MESH`, `?film=NAME`, `?menu`, `?room=CODE` (Myth II only: passes `--room CODE`, routing the
multiplayer connection straight to `/?room=CODE` or `/myth2-ws?room=CODE`; ignored and cleared from
the URL when `?game=tfl` is loaded or selected), `?metaserver=/metaserver-ws` (restricted to same-origin relative paths on public
origins), `?args=...` (extra command-line words; network-redirecting flags such as
`--metaserver-host`, `--net-join`, and `--open-url` are permitted only on localhost dev origins),
`?mute`, `?own`, `?touch=1` / `?touch=0` (force-enable or disable the mobile touch-controls overlay).

## Networking and metaserver in the browser

A browser can't open raw TCP sockets. Instead:

- **Direct dedicated-server & invite-room games:** `mandrake_client::web::Connecting::start` /
  `start_as` wraps `m2Net` (`net_ws::Socket`, which caps each WebSocket send frame to
  `MAX_WS_WRITE_CHUNK = 16_384` bytes so large transfers stay well under proxy frame limits) as a
  `mandrake_net::transport::ByteStream`, polled once a frame, and hands it to
  `mandrake_net::endpoint::Endpoint::join_over_as`. When launched from `/join/<room>` (`/?room=<room>`
  → `--room <room>`), `web_direct_server_for_room` connects via WebSocket (`/?room=<room>` or
  `/myth2-ws?room=<room>`) and automatically enters the room lobby after loading. From there the
  protocol code is identical to native for both Myth II and TFL.
- **Myth II and TFL metaserver client:** browsers connect to a metaserver through
  `mandrake-ws-proxy`'s allowlist-only metaserver bridge (`[metaserver]` in `proxy.toml`, default
  path `DEFAULT_WEB_METASERVER_PATH = "/metaserver-ws"`). `crates/mandrake-client/src/metaserver.rs`
  maps login, room, and game targets from `WebOrigin` (`web::site_origin`) into WebSocket URLs:
  - `web_bridge_login_url` → `<ws-origin>/metaserver-ws/login`
  - `web_bridge_room_url` → `<ws-origin>/metaserver-ws/room/<id>`
  - `web_bridge_game_url` → `<ws-origin>/metaserver-ws/game?target=<id>` (the proxy also accepts
    `/metaserver-ws/game/<id>`)

  `Connecting::start_metaserver` / `start_metaserver_as` joins allowlisted metaserver games over
  the bridge via `Endpoint::join_over_metaserver_as` (no 2-byte UDP greeting, preserving the
  metaserver foundation-checksum check).
- The default address is the page's own host. Browsers join games via the dedicated server or
  metaserver bridge and do not host games directly.
- `mandrake-ws-proxy` (in `mandrake-server`, see [server.md](server.md)) turns each WebSocket into a TCP
  connection to `mandrake-server` or an allowlisted metaserver endpoint. It answers keep-alive pings
  for the browser, so a background tab is not dropped, and caps each direction's buffer.

## Serving

The page needs a **secure context** (https, or `localhost`) for WebGPU and OPFS. `mandrake-ws-proxy`
serves `web_root` (the built page) on port 8080. With the site data option it also serves
`/game/list`, `/game/tags/*` and `/game/plugins/*` from the mounted game folder. The Docker image
does all of this, so see the [README](../README.md#run-the-dedicated-server-docker). Terminate TLS
in front of the container.

## Limits compared to native

- **No threads.** Cutscenes are skipped, because their decoder runs on a thread. The AV1 HD
  cutscene path isn't compiled. A network join polls instead of blocking.
- **Audio is mixed on the main thread** from a 10 ms timer, so a throttled background tab can
  stutter.
- **Native-only features are off:** direct raw-TCP `M2PT` peer plugin transfers and cross-origin
  external registry downloads (same-origin `/plugins/<8-hex>` & `/api/plugins/<8-hex>` and
  dedicated-server `Ours::Downloads` work in `MemoryVfs`), the river-bed disk cache of the enhanced
  water, native filesystem screenshots, and the AV1 HD cutscenes.
- **Browser support:** a desktop browser with WebGPU (Chromium-family or Firefox with WebGPU
  enabled), OPFS, and a secure context. The page checks for these first and explains what's missing.
- **Memory:** wasm32 has a 4 GB address space.
