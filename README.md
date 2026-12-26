<p align="center">
  <img src="assets/mandrake-icon.png" alt="Mandrake" width="128" height="128" />
</p>

# Mandrake

A modern, cross-platform open-source game engine (written in Rust) for playing Bungie's ***Myth II: Soulblighter***, ***Myth: The Fallen Lords***, and MumboJumbo's ***Myth III: The Wolf Age*** on modern hardware.

Play the full solo campaigns, load your plugins and third-party maps, play online via metaserver (Bagrada or self-hosted), host or join TCP/IP and LAN multiplayer games across Myth II (including cross-play with original 1.8.5 clients), TFL, and Myth III, and record or watch films — all powered by a modern `wgpu` renderer (Vulkan, DirectX 12, Metal) with optional Modern-Retro visual enhancements.

### Highlights
- **All three Myth games:** Play solo campaigns, saved games, cutscenes, third-party plugins, and `local/` tag overrides across Myth II (1.8.5), *The Fallen Lords* (1.5), and *Myth III* (1.3.1).
- **Multiplayer & films:** Connect via metaserver (Bagrada or self-hosted), TCP/IP, or LAN—including cross-play with original Myth II 1.8.5 clients—and record or replay films.
- **Optional modern visuals & audio:** Hardware-accelerated `wgpu` rendering (Vulkan, DirectX 12, Metal) with optional dynamic lighting, shadows, enhanced water, height fog, and HRTF 3D audio, or switch back to the original look.
- **Cross-platform tools:** Prebuilt archives for Windows, macOS, and Linux (including Steam Deck), a pre-game launcher with lobby browser and plugin manager, an in-game settings console, the Ballistic map/preset editor, a dedicated server, and a WebGPU browser client.

**[Download the latest release](https://github.com/bbeazley/mandrake/releases/latest)** — prebuilt portable archives for **Windows (x86_64 & ARM64)**, **macOS (Apple Silicon & Intel)**, and **Linux (x86_64 & ARM64 / Steam Deck)**.

**[Nightly prerelease](https://github.com/bbeazley/mandrake/releases/tag/nightly)** — automated daily development builds from `main` for testing upcoming changes (not offered by `mandrake-launcher`'s stable auto-updater).

> **Game data is not included.** You need your own legal copy of **Myth II: Soulblighter patched to 1.8.5**, **Myth: The Fallen Lords 1.5** (to play TFL), or **Myth III: The Wolf Age patched to 1.3.1** (FlyingFlip patch, to play Myth III). You can update an existing Myth II or TFL installation using the official patches from [Project Magma](https://projectmagma.net/).

---

## Quick Start

1. **Download** the archive for your OS from the [Releases page](https://github.com/bbeazley/mandrake/releases/latest).
2. **Extract** the archive directly into your `Myth II` folder (the folder containing `tags/`, `plugins/`, `recordings/`, etc.).
3. **Run Mandrake:**
   - **Windows:** double-click `mandrake-launcher.exe` (to pick games, data folders, presets, and controls) or `mandrake.exe` directly; double-click `mandrake-ballistic.exe` (or click **Ballistic Studio** in the launcher) for the Myth II Preset Studio / tag editor & Myth III 3D map and tag editor
   - **macOS:** double-click `Mandrake.app` (opens the launcher) or `Mandrake Ballistic.app` (Myth II Preset Studio / tag editor & Myth III 3D map and tag editor)
   - **Linux / Steam Deck:** run `./mandrake.sh` (opens `mandrake-launcher` with no arguments, or passes CLI flags directly to `./mandrake`); run `./mandrake-ballistic` for the Myth II Preset Studio / tag editor & Myth III 3D map and tag editor

If you extract Mandrake into a separate folder instead, it will open a folder picker on first launch so you can point it at your `Myth II` folder — the path is saved automatically to `mandrake.toml`.

### First-Launch Security Prompts (Unsigned Builds)

Prebuilt releases are not code-signed with a paid developer certificate (macOS bundles are ad-hoc signed), so your OS may show a one-time warning on first launch:

- **Windows (SmartScreen):** Click **More info** → **Run anyway**.
- **macOS (Gatekeeper):** Because releases are ad-hoc signed rather than notarized with an Apple Developer ID, macOS Sequoia (15+) shows `"Mandrake.app" is damaged and can't be opened` on downloaded apps (and removed the old Right-click → Open bypass). Remove the download quarantine flag in Terminal from your Myth II folder:
  ```bash
  xattr -dr com.apple.quarantine Mandrake.app "Mandrake Ballistic.app" mandrake-server
  ```
  *(Tip: you can also open Terminal, type `xattr -dr com.apple.quarantine ` with a trailing space, drag `Mandrake.app` and `Mandrake Ballistic.app` from Finder into the Terminal window, and press **Return**.)*

---

## Portable Configuration & Visual Presets

Mandrake is **fully portable**: its settings file (`mandrake.toml`), multiplayer profile (`net_profile.toml`), and caches (`cache/`) live right next to the executable (next to `Mandrake.app` on macOS).

- **Modern-Retro (default):** On first run, Mandrake automatically creates `mandrake.toml` beside the executable using the Modern-Retro preset (sharp sprites, Lanczos-2 UI scaling, lighting, height fog, and TFL smoothing). Edit `mandrake.toml` in any text editor to customize settings.
- **Original Look:** For the classic 1.8.5 / TFL 1.5 renderer look, launch with:
  ```
  --conf mandrake.original.toml
  ```
- **Persistent Multiplayer Profile & Myth II Import:** Multiplayer identity and metaserver settings are stored separately in `net_profile.toml` (written with `0600` permissions on Unix and redacted from debug output) so switching graphics presets never loses your profile. On first run, Mandrake automatically imports existing networking and metaserver settings from Myth II's `preferences/` folder read-only, and `mandrake-launcher`'s Controls tab can import your existing Myth II keybindings and mouse/control options directly from `preferences/input`.
- **Unified Plugin Presets:** Third-party plugins can carry `*.preset.toml` sidecars or embedded `"mandrake.preset.toml"` `text` tags (combining `[lighting]`, directional sun & cast shadows, `[fog]`, `[water]`, `[projectile_lighting]`, and swap-in `.256` landscape colormaps). Author presets visually in **Mandrake Ballistic**'s live Myth II Preset Studio, sync community presets and inspect active sidecars from `mandrake-launcher`'s Plugins tab, or validate preset files headlessly with `mandrake --check-preset FILE... [--strict]`.

---

## Playing *Myth: The Fallen Lords* (TFL 1.5)

Mandrake plays *Myth: The Fallen Lords* from the same install — select **Myth: The Fallen Lords** in `mandrake-launcher`, or launch `mandrake` directly with `--game tfl`:

- **Windows:** Right-click `mandrake.exe` → **Create shortcut** → right-click the shortcut → **Properties** → append `--game tfl` to the **Target** field (e.g. `"C:\Games\Myth II\mandrake.exe" --game tfl`).
- **macOS:** Launch from Terminal:
  ```bash
  /path/to/Mandrake.app/Contents/MacOS/mandrake --game tfl
  ```
- **Linux / Steam Deck:** Run `./mandrake.sh --game tfl`, or add `--game tfl` to the Steam shortcut's **Launch Options**.

If TFL isn't found automatically, Mandrake prompts you to pick your `Myth_TFL` folder (containing `tags/*.gor`) and saves it to `[game] tfl_data` in `mandrake.toml`.

> **TFL Sprite Interpolation:** On first TFL launch, Mandrake automatically downloads the MIT-licensed RIFE v4.6 weights (~10 MB, SHA-256 verified) into `cache/` and builds smooth in-between locomotion frames with a progress bar on the TFL loading screen. Subsequent launches are instant. You can also inspect, pre-build, rebuild, or clear the TFL sprite interpolation cache directly from `mandrake-launcher` before launching. If you are offline, Mandrake falls back cleanly to TFL's original frames.

---

## Playing *Myth III: The Wolf Age* (1.3.1)

Mandrake plays *Myth III: The Wolf Age* (patched to 1.3.1 / FlyingFlip) from the same install — select **Myth III: The Wolf Age** in `mandrake-launcher`, or launch `mandrake` directly with `--game myth3`:

- **Windows:** Right-click `mandrake.exe` → **Create shortcut** → right-click the shortcut → **Properties** → append `--game myth3` to the **Target** field (e.g. `"C:\Games\Myth II\mandrake.exe" --game myth3`).
- **macOS:** Launch from Terminal:
  ```bash
  /path/to/Mandrake.app/Contents/MacOS/mandrake --game myth3
  ```
- **Linux / Steam Deck:** Run `./mandrake.sh --game myth3`, or add `--game myth3` to the Steam shortcut's **Launch Options**.

If Myth III isn't found automatically (via `MYTH3_DATA_DIR`, `[game] myth3_data`, beside the executable, or in a Steam Proton prefix), Mandrake prompts you to pick your Myth III folder (containing `tags/small.tag` and `plugins/ffPatch.tag`) and saves it to `[game] myth3_data` in `mandrake.toml`. You can also pass `--m3-data DIR` directly.

Myth III supports deterministic lockstep multiplayer (native dialogs, all 14 game types, unit trading, smooth network unit interpolation, and dedicated server), runtime `.tag` plugins (`--plugin NAME`, repeatable), default-on loose tag overrides from `local/` in single-player (`--no-local` to disable), pure-Rust QuickTime `.mov` cutscene playback, and **Mandrake Ballistic** — the Myth II Preset Studio / tag editor and Myth III 3D map and tag editor included in every release archive (`mandrake-ballistic.exe` on Windows, `Mandrake Ballistic.app` on macOS, `./mandrake-ballistic` on Linux, or launchable directly from `mandrake-launcher`) featuring a Myth III Map Linter, Gameplay Tag Editors, and Colormap Painting / Lightmap Baking for creating and packaging plugins.

### Quality-of-Life Shortcuts
- **`~` (`Shift + Backquote`)** opens the floating in-game settings console for live visual, audio, control, and plugin/preset tuning (`save` persists modified settings to `mandrake.toml`).
- **`F6`** toggles the top status bar across Myth II, TFL, and Myth III (`Shift+F6` toggles the bottom control bar in Myth II).
- **Modern mouse controls (opt-in):** enable **Modern Mouse Controls** in `mandrake-launcher`'s Controls tab, the `~` console, or `[controls.options] modern_mouse_controls = true` for left-click select / band-select and right-click move / attack.
- **Shift+drag** the overhead minimap to resize it dynamically (as in the original Myth II 1.8.5 engine).
- **Ctrl + / Ctrl -** adjusts the interface zoom level and persists it to `mandrake.toml` (and adjusts launcher UI scale `75%`–`200%` in `mandrake-launcher`).
- **`[` / `]`** adjusts night-map ambient brightness (`-50%` to `+100%`) while keeping dynamic lighting and point-light shadows active, and persists `[display] night_brightness` to `mandrake.toml` (also adjustable via **Darken / Brighten** buttons in `mandrake-launcher`).
- **Shift+click New Game** unlocks all campaign missions; **Shift+Ctrl+click New Game** unlocks all missions including secret missions across Myth II, TFL, and Myth III.
- **`F10`** toggles the Film Theater replay HUD (play/pause, `0.25x`–`16x` speeds, timeline scrubbing, and live Army/Kill-Feed overlay) while watching films in Myth II, TFL, or Myth III.

---

## Steam Deck (Gaming Mode)

1. In Desktop Mode, extract the Linux x86_64 archive into your Myth II folder (or to `~/Games/mandrake` with your Myth II data in `~/Games/mandrake/data`).
2. In Steam (Desktop Mode): **Games → Add a Non-Steam Game to My Library → Browse** and select `mandrake.sh` (set the file filter to *All Files*).
3. Open **Properties → Compatibility** and leave no compatibility tool forced (or choose *Steam Linux Runtime*). **Do not use Proton** — Mandrake is a native Linux binary and will crash under Proton.
4. *(Optional)* Leave **Launch Options** empty to open `mandrake-launcher`, or set flags such as `--game tfl`, `--game myth3`, or `--conf mandrake.original.toml` to launch `mandrake` directly.
5. Switch back to Gaming Mode and select a mouse-and-keyboard Steam Input layout (e.g. *Keyboard (WASD) and Mouse* with trackpad as mouse).

---

## Troubleshooting & FAQ

- **GPU Requirements:** Mandrake requires a GPU supporting **DirectX 12 / Vulkan** (Windows), **Metal** (macOS), or **Vulkan** (Linux / Steam Deck). Update your GPU drivers if the window fails to open.
- **Where are saves and recordings stored?** In `saved games/` and `recordings/` inside your Myth II folder, compatible with the original game. Mandrake does not overwrite the original game's preference files.
- **How do I see debug logs?** Launch Mandrake from a terminal with `RUST_LOG=info` (stderr carries logs; stdout prints the carnage report when a map ends).
- **How do I report a bug or crash?** Click **Report Bug** in `mandrake-launcher` (or if Mandrake crashes, the launcher opens the crash report dialog automatically with redacted logs and crash context). Every submission is strictly opt-in with a full preview, automatic redaction of usernames/home paths/IPs, and an offline **Save bundle** option.
- **Antivirus false positives:** Unsigned Rust binaries occasionally trigger Windows Defender heuristics; you can verify any download against `SHA256SUMS.txt` on the Releases page or build from source below.

---

## Building from Source

Mandrake is written in **Rust (stable, edition 2024)**.

### Prerequisites

- **All platforms:** [Rust stable toolchain](https://rustup.rs/) (`rustup`)
- **Windows:** Visual Studio Build Tools with the *Desktop development with C++* workload
- **macOS:** Xcode Command Line Tools (`xcode-select --install`)
- **Linux:** `libasound2-dev` (ALSA), `pkg-config`, `cmake`, and `nasm` (on x86_64 for AV1 cutscene assembly), plus Wayland/X11 and Vulkan runtime libraries
- **Nix (optional):** `nix develop` using the included `flake.nix` provides the complete toolchain (including `wasm32-unknown-unknown`, `wasm-bindgen-cli`, `binaryen`, and `nasm`)

### Compile

```bash
# Native client and pre-game launcher (outputs target/release/mandrake and mandrake-launcher)
cargo build --release --locked -p mandrake-client --bin mandrake -p mandrake-launcher --bin mandrake-launcher

# Mandrake Ballistic (Myth II Preset Studio / tag editor & Myth III 3D map and tag editor)
cargo build --release --locked -p mandrake-ballistic --bin mandrake-ballistic

# Dedicated server, WebSocket proxy & standalone metaserver (self-hosted multiplayer)
cargo build --release --locked -p mandrake-server --bin mandrake-server --bin mandrake-ws-proxy --bin mandrake-metaserver

# Data inspection tools (tag archives & recordings)
cargo build --release --locked -p m2-tag-dump -p m2-rec-dump

# Run self-contained unit tests (no game data required)
cargo test --workspace --locked
```

### Command-Line Options

Run `mandrake --help` for the full list. Common flags:

| Option | Effect |
|---|---|
| `--archive PATH` | Path to `tags/small install` (overrides auto-detection) |
| `--game tfl` / `--game myth3` | Launch *Myth: The Fallen Lords* or *Myth III: The Wolf Age* |
| `--tfl-data DIR` | Path to your `Myth_TFL` folder |
| `--tfl-plugin NAME` | With `--game tfl`, activate an external `.gor` plugin from `tags/plugins/` for Single Player and Multiplayer |
| `--tfl-15-wire` | With `--game tfl`, enable strict TFL 1.5 peer wire compatibility mode |
| `--m3-data DIR` | Path to your Myth III folder (containing `tags/small.tag`) |
| `--plugin NAME` | Load an installed Myth II or Myth III `.tag` plugin (repeatable) |
| `--no-local` | Disable default single-player loose tag overrides from `local/` (Myth II & Myth III; always disabled in multiplayer and replays) |
| `--conf FILE` | Use an alternate config file (e.g. `mandrake.original.toml`) |
| `--write-default-conf FILE` | Write all shipped settings with comments, then exit |
| `--check-preset PATH... [--strict]` | Validate unified `*.preset.toml` / `.lighting.toml` sidecars without opening a window, then exit |
| `--console-open` | Start with the floating in-game settings console (`~`) open |
| `--ao off\|low\|high` | Opt-in half-resolution GTAO ambient occlusion on terrain and opaque 3D models (`off` by default) |
| `--lighting-sun-softness FACTOR` | Directional sun 24-tap PCSS shadow penumbra softness (`0` to `3`, default `1`; `0` for fixed contact PCF) |
| `--water enhanced\|low\|off` | Water quality: `enhanced` (full FFT waves, reflections, caustics, foam), `low` (lightweight animated surface + shore waves), or `off` (original media) |
| `--fire enhanced\|off` | Enable HDR fire, explosions, magic/lightning bloom, colored sparks, shockwave ripples, and dynamic light bounce (Myth II & Myth III) |
| `--night-brightness PCT` | Adjust night-map ambient brightness (`-50` to `+100`) while keeping dynamic lighting and shadows active |
| `--enhancement-packs PACK,...` | Override type-6 enhancement pack precedence (e.g. detail texture packs) |
| `--async-streaming on\|off` / `--stream-budget-mb MB` | Background asset streaming and per-frame GPU upload budget (`0.5`–`64.0` MiB, default `4.0`) |
| `--3d-sound on\|off\|hrtf` / `--hrtf on\|off` / `--reverb auto\|on\|off` | Control 3D spatial audio, MIT KEMAR binaural headphone HRTF, and EAX reverb (`auto` skips outdoor presets) |
| `--play MESH --difficulty 0..4` | Jump straight into a solo level (e.g. `cr01`) |
| `--replay NAME` | Replay a film from `recordings/` |
| `--net-host PORT` / `--net-join HOST:PORT` | Host or join a TCP/IP game (default port `3453`) |
| `--room CODE` / `--open-url URL` | Join a hosted multi-room lobby by room code or open a `mandrake://` room invite link (prompts before connecting) |
| `--metaserver-plugin NAME` / `--metaserver-host ADDR` | Select a type-7 metaserver plugin or override the metaserver login host / WebSocket bridge URL |
| `--metaserver-room ID` / `--metaserver-join-host USER` / `--metaserver-join-game NAME` / `--metaserver-host-game` / `--metaserver-guest` | Connect directly to a metaserver room, join a hosted game, or open the host screen on startup (Myth II, TFL, and Myth III) |
| `--width W --height H` | Window size when not fullscreen |
| `--headless --screenshot out.png --ticks N` | Render a frame headless |

---

## Self-Hosting: Dedicated Server, Local AI Bots & Web Client

Every release archive ships **`mandrake-server`** (`mandrake-server.exe` on Windows) alongside `server.example.toml` for zero-config local and LAN Myth II hosting (including tactical AI bots), and the full server + WebSocket proxy (`mandrake-ws-proxy`) + WebGPU browser client (`mandrake-web`) can also be self-hosted via Docker or from source.

### Local / LAN Dedicated Server & AI Bots (Zero Config)

1. Run **`mandrake-server.exe`** (Windows) or **`./mandrake-server`** (macOS / Linux) with no arguments. It automatically finds your Myth II 1.8.5 folder (beside the executable, via `[game] myth2_data` from `mandrake-launcher`, or via `MYTH2_DATA_DIR`) and hosts `"Myth II Server"` on TCP port `3453`.
2. In Mandrake (or original Myth II 1.8.5), open **Multiplayer → Join Game** and join **`"Myth II Server"`** (`127.0.0.1:3453`). The first Mandrake player to join owns the lobby and can change maps, modes, and plugins in **Game Options**.
3. Type **`.bot 3`** in Myth II lobby chat (or `!bot 3` from original Myth II 1.8.5) to add tactical AI bots in Body Count, Last Man on the Hill, or King of the Hill (`.bot 0` to clear).
4. To customize the port, server name, password, TFL / Myth III hosting, or metaserver auto-registration, copy `server.example.toml` to `server.toml` beside `mandrake-server` (preserved across launcher updates) or pass `mandrake-server my-server.toml`.

### Docker (Server + Web Client)

```bash
mkdir -p docker/config docker/films docker/logs
docker/build.sh                                      # or: docker compose -f docker/compose.yaml build
MYTH2_DATA="/path/to/Myth II" docker compose -f docker/compose.yaml up -d
curl -s http://127.0.0.1:8080/healthz                # ok
```

- **Port `3453/tcp`** accepts native Mandrake and original 1.8.5 clients (dedicated hosts can also auto-register Myth II and Myth III lobbies with a metaserver via `[metaserver]` in `server.toml`), and **ports `3460–3467/tcp`** serve on-demand multi-room lobbies when `M2_ROOMS_ENABLED=1` (`3454/tcp` for optional TFL hosting).
- **Port `8080`** (bound to `127.0.0.1` by default) serves the WebGPU web client, `/join/<room>` room invite links & web room picker, `/myth2-ws` game proxy, and optional allowlist-only `/metaserver-ws` metaserver bridge; place behind HTTPS for remote players.
- Set **`M2_SITE_DATA=1`** only with data you are permitted to distribute (such as the Myth II demo).

### Building the Web Client Manually

```bash
rustup target add wasm32-unknown-unknown
cargo build --release --locked --target wasm32-unknown-unknown -p mandrake-web --lib
wasm-bindgen --target web --out-dir web/pkg target/wasm32-unknown-unknown/release/mandrake_web.wasm
mkdir -p web/js && cp crates/mandrake-web/js/*.js web/js/
cp scripts/web/client.html web/index.html && cp scripts/web/client.js web/
```

See [docs/server.md](docs/server.md) and [docs/web.md](docs/web.md) for full self-hosting details.

---

## Architecture & Documentation

- [docs/SPEC.md](docs/SPEC.md) — full architecture, crate map, tick/frame model, and subsystem specs
- [AGENTS.md](AGENTS.md) — contributor and coding-agent guide

---

## Licence

Mandrake's source code is dual-licensed under either of:

- **MIT License** ([LICENSE-MIT](LICENSE-MIT))
- **Apache License, Version 2.0** ([LICENSE-APACHE](LICENSE-APACHE))

at your option. Third-party crate and model notices are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

*Myth II: Soulblighter*, *Myth: The Fallen Lords*, and *Myth III: The Wolf Age* game data (tags, maps, sounds, artwork) remain the property of their respective owners and are not included in this repository.
