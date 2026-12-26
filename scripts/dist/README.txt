Mandrake @VERSION@ — Myth II: Soulblighter, TFL & Myth III Source Port
======================================================================

Game data is NOT included. You need your own legal installation of:
  - Myth II: Soulblighter patched to 1.8.5 (https://projectmagma.net/)
  - Myth: The Fallen Lords patched to 1.5 (optional)
  - Myth III: The Wolf Age patched to 1.3.1 / FlyingFlip (optional)

Quick Start
-----------
1. Extract this archive into your Myth II folder (the folder holding tags/,
   plugins/, recordings/, and so on) — or into any folder of your choice:

     Myth II/
       mandrake-launcher (or mandrake-launcher.exe / Mandrake.app)
       mandrake (or mandrake.exe)
       mandrake-ballistic (or mandrake-ballistic.exe / Mandrake Ballistic.app)
       mandrake-server (or mandrake-server.exe)
       mandrake.original.toml
       server.example.toml
       tags/
       plugins/
       recordings/

2. Launch the graphical pre-game launcher:
   - Windows: double-click mandrake-launcher.exe (or mandrake.exe directly)
   - macOS: double-click Mandrake.app
   - Linux / Steam Deck: run ./mandrake.sh (opens mandrake-launcher with no
     arguments; passing any CLI flags launches ./mandrake directly)

   The launcher lets you pick your Myth II / TFL / Myth III data folders,
   choose or customize visual and control presets, browse live Bagrada
   metaserver rooms and games, and click Play. It can also check for and
   install new Mandrake releases automatically via the Update button or
   startup notification.

   To open Mandrake Ballistic — the Myth II 3D viewport, live Preset Studio &
   tag editor and Myth III 3D map & tag editor — click Ballistic Studio in
   mandrake-launcher, or launch mandrake-ballistic.exe (Windows),
   Mandrake Ballistic.app (macOS), or ./mandrake-ballistic (Linux).

First-Launch Warnings (Unsigned Builds)
---------------------------------------
- Windows SmartScreen: click "More info", then "Run anyway".
- macOS Gatekeeper: because releases are ad-hoc signed rather than notarized
  with an Apple Developer ID, macOS Sequoia (15+) shows an "is damaged and
  can't be opened" warning on downloaded apps. Open Terminal, type:
      xattr -dr com.apple.quarantine
  (with a trailing space), drag Mandrake.app and "Mandrake Ballistic.app"
  into the Terminal window, and press Return — or run:
      xattr -dr com.apple.quarantine Mandrake.app "Mandrake Ballistic.app" mandrake-server
  from your Myth II folder.

Portable Settings & Cache
-------------------------
Mandrake is fully portable:
- Settings (mandrake.toml, launcher.toml, custom presets) live beside the
  executables (or beside Mandrake.app on macOS).
- On first run, Modern-Retro defaults are used (smooth visuals, enhanced 3D
  water, Lanczos-2 UI, TFL smoothing).
- Press ~ (Shift+Backquote) in-game to open the floating settings console for
  live visual, audio, control, and preset tuning (and to save changes).
- Caches (such as TFL sprite interpolation) are stored in cache/ beside
  mandrake.
- To launch mandrake directly with the classic 1.8.5 / TFL 1.5 look:
      mandrake --conf mandrake.original.toml

Playing Myth: The Fallen Lords (TFL 1.5) & Myth III (1.3.1)
-----------------------------------------------------------
Select The Fallen Lords or Myth III in mandrake-launcher and browse to its
folder, or launch mandrake directly with:
    --game tfl
    --game myth3

(On macOS, direct CLI flags go to Mandrake.app/Contents/MacOS/mandrake.)
On first TFL launch, Mandrake downloads the MIT-licensed RIFE v4.6 weights
once and builds the sprite interpolation cache automatically.
To author Myth II visual presets and tags or edit Myth III 3D maps, tags, and
plugins, open Mandrake Ballistic from mandrake-launcher or run
mandrake-ballistic directly (mandrake-ballistic.exe on Windows,
Mandrake Ballistic.app on macOS, or ./mandrake-ballistic on Linux).

Dedicated Server & Local AI Bots (mandrake-server)
--------------------------------------------------
Every release archive includes mandrake-server (mandrake-server.exe on Windows)
with zero-config local and LAN Myth II startup:
1. Double-click mandrake-server.exe (Windows) or double-click / run
   ./mandrake-server in Terminal (macOS / Linux). It automatically finds your
   Myth II folder (beside the executable or from mandrake-launcher's settings)
   and hosts "Myth II Server" on TCP port 3453.
2. Launch Myth II in Mandrake (or original Myth II 1.8.5), open
   Multiplayer -> Join Game, and join "Myth II Server". As the first Mandrake
   player to join, you own the lobby and can pick any map, mode, or plugin in
   Game Options.
3. In Myth II lobbies (Body Count, Last Man on the Hill, or King of the Hill),
   type .bot 3 in lobby chat (or !bot 3 from original Myth II 1.8.5) to add
   tactical AI bot opponents (.bot 0 to clear).
4. To customize the port, server name, password, game, or metaserver hosting,
   copy server.example.toml to server.toml beside mandrake-server and edit it
   (your custom server.toml is preserved across launcher updates).

Steam Deck (Gaming Mode)
------------------------
1. In Desktop Mode, extract this archive into your Myth II folder (or unpack to
   ~/Games/mandrake and place your Myth II folder at ~/Games/mandrake/data).
2. In Steam (Desktop Mode): Games -> Add a Non-Steam Game -> Browse -> select
   mandrake.sh (set file filter to "All Files").
3. Properties -> Compatibility: leave unchecked or choose "Steam Linux Runtime".
   Never force Proton (native Linux binaries will crash under Proton).
4. Leave Launch Options empty to open mandrake-launcher, or set direct flags
   such as --game tfl, --game myth3, or --conf mandrake.original.toml to
   skip the launcher and start the game directly.
5. In Gaming Mode, use a mouse+keyboard Steam Input layout (trackpad as mouse).

Licences
--------
Mandrake's source code is dual-licensed under MIT OR Apache-2.0 (LICENSE-MIT,
LICENSE-APACHE). Third-party licences are in THIRD_PARTY_NOTICES.md.
Myth II, Myth: The Fallen Lords, and Myth III game data remain the property
of their respective owners.
