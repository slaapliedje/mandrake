<p align="center">
  <img src="assets/mandrake-icon.png" alt="Mandrake" width="128" height="128" />
</p>

# Mandrake

A modern, cross-platform open-source game engine (written in Rust) for playing Bungie's ***Myth II: Soulblighter***, ***Myth: The Fallen Lords***, and MumboJumbo's ***Myth III: The Wolf Age*** on modern hardware.

Play the full solo campaigns, load your plugins and third-party maps, play online via metaserver (Bagrada, Gate of Storms, or self-hosted), host or join TCP/IP and LAN multiplayer games across Myth II (including cross-play with original 1.8.5 clients), TFL, and Myth III, and record or watch films — all powered by a modern `wgpu` renderer (Vulkan, DirectX 12, Metal) with optional Modern-Retro visual enhancements.

### Highlights
- **Full Myth II (1.8.5), TFL (1.5) & Myth III (1.3.1) playability:** Solo campaigns with veterans, saved games, pure-Rust `.smk` and QuickTime `.mov` cutscenes, plugins/third-party maps (including Myth III runtime plugins and `local/` tag overrides), and complete original UI/menus across all three games.
- **Multiplayer & 1.8.5 compatibility:** Myth II 1.8.5 metaserver support (Bagrada, Gate of Storms, type-7 server plugins, plus a standalone `mandrake-metaserver`), TCP/IP and LAN multiplayer that interoperates with original 1.8.5 peers, Myth III deterministic lockstep multiplayer (all 14 scoring modes, unit trading, and dedicated server), TFL external `.gor` plugins and `--tfl-15-wire` compatibility mode, plus deterministic film recording and tick-for-tick replay of original films.
- **Modern graphics & retro authenticity:** Hardware-accelerated rendering via `wgpu` (Vulkan, DirectX 12, Metal) with Modern-Retro defaults (sharp sprites, Lanczos-2 UI scaling, height fog, real-time dynamic point-light and fire shadows across Myth II, TFL, and Myth III via `--lighting on` with animating scenery and darkness-scaled firelight, enhanced water, opt-in `--fire enhanced` HDR fire and explosions for Myth II and Myth III, automatic TFL locomotion sprite interpolation, automatic conflict resolution for detail texture enhancement packs, skeletal 3D models with shadow mapping and opt-in ragdolls for Myth III, fast parallel mission loading with background briefing preload, and the opt-in `F10` Film Theater replay HUD with timeline scrubbing, `0.25x`–`16x` speeds, and live Army/Kill-Feed overlay across all three games) — or switch to the authentic original 1.8.5 / TFL 1.5 / 1.3.1 look with one flag.
- **Tools & portability:** Native builds for Windows (x86_64 & ARM64), macOS (Apple Silicon & Intel), and Linux (x86_64, ARM64, and Steam Deck), a pre-game launcher (`mandrake-launcher`) with a Plugins & Mod Manager (named profiles, ZIP/file installer) and TFL Sprite Cache Manager, **Mandrake Ballistic** (`mandrake-ballistic`, a standalone Myth III map and tag editor featuring a Map Linter, Gameplay Tag Editors, and Colormap Painting / Lightmap Baking), plus a self-hosted dedicated server and WebGPU browser client with Myth II and TFL support.

**[Download the latest release](https://github.com/bbeazley/mandrake/releases/latest)** — prebuilt portable archives for **Windows (x86_64 & ARM64)**, **macOS (Apple Silicon & Intel)**, and **Linux (x86_64 & ARM64 / Steam Deck)**.

> **Game data is not included.** You need your own legal copy of **Myth II: Soulblighter patched to 1.8.5**, **Myth: The Fallen Lords 1.5** (to play TFL), or **Myth III: The Wolf Age patched to 1.3.1** (FlyingFlip patch, to play Myth III). You can update an existing Myth II or TFL installation using the official patches from [Project Magma](https://projectmagma.net/).

---

## Quick Start

1. **Download** the archive for your OS from the [Releases page](https://github.com/bbeazley/mandrake/releases/latest).
2. **Extract** the archive directly into your `Myth II` folder (the folder containing `tags/`, `plugins/`, `recordings/`, etc.).
3. **Run Mandrake:**
   - **Windows:** double-click `mandrake-launcher.exe` (to pick games, data folders, presets, and controls) or `mandrake.exe` directly; double-click `mandrake-ballistic.exe` for the Myth III map and tag editor
   - **macOS:** double-click `Mandrake.app` (opens the launcher) or `Mandrake Ballistic.app` (Myth III map and tag editor)
   - **Linux / Steam Deck:** run `./mandrake.sh` (opens `mandrake-launcher` with no arguments, or passes CLI flags directly to `./mandrake`); run `./mandrake-ballistic` for the Myth III map and tag editor

If you extract Mandrake into a separate folder instead, it will open a folder picker on first launch so you can point it at your `Myth II` folder — the path is saved automatically to `mandrake.toml`.

### First-Launch Security Prompts (Unsigned Builds)

Prebuilt releases are currently unsigned, so your OS may show a one-time warning on first launch:

- **Windows (SmartScreen):** Click **More info** → **Run anyway**.
- **macOS (Gatekeeper):** Right-click `Mandrake.app` (or `Mandrake Ballistic.app`) → **Open** (or open *System Settings → Privacy & Security → Open Anyway*). Alternatively, remove the quarantine attribute in Terminal:
  ```bash
  xattr -dr com.apple.quarantine Mandrake.app "Mandrake Ballistic.app"
  ```

---

## Portable Configuration & Visual Presets

Mandrake is **fully portable**: its settings file (`mandrake.toml`) and caches (`cache/`) live right next to the executable (next to `Mandrake.app` on macOS).

- **Modern-Retro (default):** On first run, Mandrake automatically creates `mandrake.toml` beside the executable using the Modern-Retro preset (sharp sprites, Lanczos-2 UI scaling, lighting, height fog, and TFL smoothing). Edit `mandrake.toml` in any text editor to customize settings.
- **Original Look:** For the classic 1.8.5 / TFL 1.5 renderer look, launch with:
  ```
  --conf mandrake.original.toml
  ```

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

Myth III supports deterministic lockstep multiplayer (native dialogs, all 14 game types, unit trading, and dedicated server), runtime `.tag` plugins (`--plugin NAME`, repeatable), loose tag overrides from `local/` (`--m3-local`), pure-Rust QuickTime `.mov` cutscene playback, and **Mandrake Ballistic** — a standalone 3D map and tag editor included in every release archive (`mandrake-ballistic.exe` on Windows, `Mandrake Ballistic.app` on macOS, `./mandrake-ballistic` on Linux) with a Map Linter, Gameplay Tag Editors, and Colormap Painting / Lightmap Baking for creating and packaging Myth III plugins.

### Quality-of-Life Shortcuts
- **Shift+drag** the overhead minimap to resize it dynamically (as in the original Myth II 1.8.5 engine).
- **Ctrl + / Ctrl -** adjusts the interface zoom level and persists it to `mandrake.toml`.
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

# Mandrake Ballistic (Myth III map & tag editor)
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
| `--tfl-15-wire` | With `--game tfl`, enable strict TFL 1.5 peer wire compatibility mode |
| `--m3-data DIR` | Path to your Myth III folder (containing `tags/small.tag`) |
| `--plugin NAME` | Load an installed Myth II or Myth III `.tag` plugin (repeatable) |
| `--m3-local` | With `--game myth3`, overlay loose tag files from `local/` |
| `--conf FILE` | Use an alternate config file (e.g. `mandrake.original.toml`) |
| `--write-default-conf FILE` | Write all shipped settings with comments, then exit |
| `--fire enhanced\|off` | Enable HDR fire, explosions, embers, bloom, and firelight (Myth II & Myth III) |
| `--enhancement-packs PACK,...` | Override type-6 enhancement pack precedence (e.g. detail texture packs) |
| `--3d-sound on\|off` / `--reverb auto\|on\|off` | Control 3D spatial audio and EAX reverb (`auto` skips outdoor presets) |
| `--play MESH --difficulty 0..4` | Jump straight into a solo level (e.g. `cr01`) |
| `--replay NAME` | Replay a film from `recordings/` |
| `--net-host PORT` / `--net-join HOST:PORT` | Host or join a TCP/IP game (default port `3453`) |
| `--width W --height H` | Window size when not fullscreen |
| `--headless --screenshot out.png --ticks N` | Render a frame headless |

---

## Self-Hosting: Dedicated Server & Web Client

The dedicated server (`mandrake-server`), WebSocket proxy (`mandrake-ws-proxy`), and WebGPU browser client (`mandrake-web`) are designed for self-hosting via Docker or from source.

### Docker (Server + Web Client)

```bash
mkdir -p docker/config docker/films docker/logs
docker/build.sh                                      # or: docker compose -f docker/compose.yaml build
MYTH2_DATA="/path/to/Myth II" docker compose -f docker/compose.yaml up -d
curl -s http://127.0.0.1:8080/healthz                # ok
```

- **Port `3453/tcp`** accepts native Mandrake and original 1.8.5 clients.
- **Port `8080`** (bound to `127.0.0.1` by default) serves the WebGPU web client and `/myth2-ws` WebSocket proxy; place behind HTTPS for remote players.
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
