//! Replays a film on a V4 screen: the simulation at 30 ticks a second, the landscape drawn by
//! m2soft's Maggie path and the units by its sprite path (the sprite list the PC client draws,
//! from mandrake-sprites), with the camera following the recording player's units. Elsewhere than
//! the 68k there is no screen: it draws the same frames off screen and writes the last one.
//!
//! m2view DATA_DIR (FILM | --play MAP [--difficulty N] | --net-join HOST:PORT | --menu) [--seconds N] [--size WxH] [--shot OUT.ppm] [--team N] [--cache DIR|off] [--sprites maggie|cpu] [--mip on|off] [--lod off|HEIGHT] [--cover-check] [--camera-demo] [--cull on|off] [--models on|off] [--hud on|off] [--scores on|off] [--log FILE]
//!   --seconds  stop after N seconds (default: at the film's end, or Esc / F10 / RAM:m2quit)
//!   --shot     where a screenshot goes (RAM:m2shot asks for one; one is always written at
//!              the end); default m2view.ppm
//!   --still    keep the ground's and the models' picture while the camera stands (default on)
//!   --marks    blood, scorch marks and footprints on the ground (default on)
//!   --shots T,.. a picture after each of these ticks (SHOT.T.ppm, with its `camera:` line), then
//!              quit; the game runs on a clock of its own, as fast as it can
//!   --play     a solo game of MAP (its mesh tag id, or part of its name) instead of a film;
//!              --difficulty 0-4 (default 2)
//!   --restore FILE  restore a saved game (one from the game's `saved games` folder) and play on
//!   --net-join HOST:PORT  join a network game hosted there (the PC client's `--net-host`, the
//!              original game, or a dedicated server), say Ready, and play it once the host
//!              starts it; --net-name NAME is the player's name (default "Apollo V4")
//!   --menu-net-join HOST:PORT  the menus go to Multiplayer, TCP/IP and Join by Address
//!              themselves, then press Ready in the lobby (a test of the lobby screens)
//!   --menu-net-host PORT  the same, hosting on PORT; Start once another player is in and ready
//!   --menu-net-minutes N  with --menu-net-host: Body Count for N minutes (set in the Options)
//!   --save-at S  quicksave S seconds in (a test of saving)
//!   --seed-at T  print the sim's random seed once tick T has run (to compare runs)
//!   --seed N   the --play game's seed (otherwise from the clock)
//!   --look X,Y start the camera over world point X,Y (engine units, as the map's markers)
//!   --progress FILE  where the campaign progress is read and saved (default CACHE/progress.txt;
//!              the first time, the original game's `preferences/game 2` is imported if present)
//!   --menu-click X,Y  as --menu-demo, but the first click is at X,Y of the 640x480 menu
//!              (New Game is 213,235; Saved Films 213,345; Replay Intro 213,400)
//!   --pause-at S  in a level started from the menus, open the pause menu (Esc) after S seconds;
//!   --pause-click X,Y  then click X,Y of it two seconds later (Esc opens it when playing)
//!   --win-after S  testing: the level is won after S seconds (as the map's own victory action),
//!              so a campaign's debriefing and next level can be reached unattended
//!   --bot      the bot plays (`m2bot`): the menus as --menu-demo, New Game on the easiest
//!              difficulty, then level after level with the mouse and the keys, again after a
//!              loss, until --bot-wins N levels are won; --fast runs a tick a frame, not in
//!              real time
//!   --cutscene NAME --menu-headless  decode it without a screen and print a checksum of every
//!              frame's pixels and palette (to compare the 68k decoder with the PC's)
//!   --cutscene NAME  play one cutscene (DATA_DIR/cutscenes/NAME.smk, from the Windows CD) and
//!              stop; any key or click skips it
//!   --menu     the game's own menus (main menu, New Game, briefing); the level chosen is then
//!              played as with --play. --menu-demo clicks New Game and presses Return every
//!              2 s; --menu-headless does that without a screen (for the emulator)
//!   --team     the team whose units the camera follows (default 0, the film's player's) until
//!              the camera is moved: the bound keys (keypad or W/A/S/D-style, as the client's
//!              controls) or the pointer at a screen edge
//!   --camera-demo  move the camera by itself (turn, forward, zoom, orbit from 2 s to 10 s), to
//!              test it without a keyboard
//!   --play-demo  with --play: drag a box around the units at 2 s and click the ground at 4 s
//!   --key-at S:K[:H]  press the Amiga raw key K (hex) at S seconds, hold it H s (0.1)
//!   --click-at S:X:Y[:R]  a left (R: right) click at screen pixel X,Y at S seconds
//!   --wheel-at S:N  the mouse wheel turned N notches at S seconds (positive away from the user)
//!   --hud      the interface: the bars, the console lines, the score table and the overhead
//!              map (default on)
//!   --scores   show the score table all the time, as holding its key (default off: only when
//!              the game shows it itself)
//!   --sprite-layout  how Maggie holds the sprite images: `pages` (default), packed into
//!              1024x1024 textures; `own`, a small texture each (its rows stay in Maggie's
//!              texture cache); `mixed`, own textures up to 64x64 and pages for the rest
//!   --cache    where the encoded Maggie tiles and the simplified ground are kept between
//!              runs (default DATA_DIR/m2cache, made if missing)
//!   --lod      how far the simplified ground may lie from the map's, in cells (default 0.25), or
//!              `off` for the map's own triangles
//!   --models   the map's 3D models (houses, walls), drawn by Maggie with a depth buffer that the
//!              sprites are tested against (default on)
//!   --scenery  the map's scenery sprites (trees, stumps, fence posts) and the strips between them
//!              (fence rails), as the client's (default on)
//!   --weather  the map's rain or snow, as the client's particles (default on)
//!   --glow     the glow that fires and burning projectiles cast on the ground (default on)
//!   --water    reflections in the water and its surface's wobble (default on; units wading
//!              are always cut at the surface)
//!   --shadows  the units' shadows on the ground (default on)
//!   --edge-scroll  the pointer at a screen edge moves the camera (default on; `off` for timing
//!              runs, where a pointer left in a corner would scroll the camera off the film)
//!   --rain     where the CPU's drops come from: `field` (default), the map's particle field
//!              as the original lays it out (its tile repeated over the map, each copy of each
//!              drop tested); `near`, a look for the V4: about as many drops as `field` shows,
//!              each falling with the field's speed, wind and images, kept in view and placed
//!              again when one leaves it (a fraction of the cost)
//!   --rain-draw  how the drops are drawn: `cpu` (default), short blended lines straight into the
//!              frame, found without the client's view region; `maggie`, the client's sprite
//!              quads through Maggie, as before
//!   --fog      the map's fog: `engine` (default), the original's depth fog (the client's
//!              `--fog engine`): a 4x4-pixel map of depths gives Maggie's light per span, then
//!              one pass adds each cell's fog colour (`m2soft::fog`); `off`, none
//!   --ammx         `off`: plain code where the core's AMMX unit would be used (`auto`, default: the
//!                  64-bit or 128-bit unit by the core's number)
//!   --shadow-ammx  shadows mixed toward the map's dark colour with AMMX (`on`, default: four
//!              pixels at a time) or with the integer kernel (`off`)
//!   --fog-keep  keep the fog's depth map from the last frame while the view is unchanged (`on`,
//!              default) or rasterise it every frame (`off`)
//!   --fog-cell  the landscape's fog depths are found per `4` (default) or `8` pixels square; 8
//!              costs a quarter of the cells (each spread to four 4x4 cells for the spans)
#![cfg_attr(target_arch = "m68k", feature(asm_experimental_arch))]

mod arne;
mod bars;
mod clicks;
mod cutscene;
mod ground;
mod hands;
mod input;
mod map;
mod menu;
mod models;
mod net;
mod overlay;
mod play;
mod pointer;
mod save;
mod smoketest;
mod sound;
mod wobble;

use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use m2soft::Landscape;
use m2soft::fast::{FastLandscape, Frame16, Scratch, draw_landscape_split};
use m2soft::maggie::{MaggieLandscape, MaggieSpans};
use m2soft::models::ModelScene;
use m2soft::sprites::{SpritePages, SpriteStore, Sprites, draw_sprites};
use m2soft::still::Plan;
use mandrake_hud::net_lines;
use mandrake_sim::Simulation;
use mandrake_sim::net_game::SystemEvent;
use mandrake_sprites::corpse::EngineDeathGroups;
use mandrake_sprites::decode::SpriteAtlasBuilder;
use mandrake_sprites::drawn_world::{Cull, drawn_world_kept_into};
use mandrake_sprites::frame::finish_sprites_into;
use mandrake_sprites::interface_state::InterfaceView;
use mandrake_sprites::object_bounds::mons_postprocess_of;
use mandrake_sprites::object_history::{frame_fraction, shows_history_shape};
use mandrake_sprites::scenery::SceneryAnimator;
use mandrake_sprites::scenery_billboards::{
    SceneryPart, SceneryView, generate_connector_billboards,
    generate_scenery_billboards_with_options,
};
use mandrake_sprites::shadows::ObjectShadow;
use mandrake_sprites::sprite_manager::{SpriteManager, SpriteSet};
use mandrake_sprites::unit_anim::{EngineIdleModel, UnitAnimator, unit_motions};
use mandrake_sprites::unit_billboards::{
    ShadowList, UnitShadowCache, generate_unit_billboards_into,
};
use mandrake_view::billboard::{SpritePassOrder, SpritePassScratch};
use mandrake_view::camera::Camera;

const _: () =
    assert!(m2soft::sprites::TEAM_CACHE_FLAG == mandrake_sprites::decode::TEAM_CACHE_FLAG);

/// The share of the map's light colour that glows add at most, and the summed shade levels at
/// which they reach it: calibrated against the client's glows, which raise the landscape's
/// shading (its lightest level is a few levels above sunlit ground).
const GLOW_SHARE: f32 = 0.2;
const GLOW_FULL: u8 = 16;
const TICK: Duration = Duration::from_nanos(1_000_000_000 / 30);
/// Ticks stepped at most per drawn frame: past that the film runs slower than real time.
const MAX_CATCH_UP: u32 = 4;
/// Texels of ground marks encoded a frame (the rest wait for the next ones).
const MARKS_A_FRAME: u32 = 2048;

/// How long new marks wait to be drawn while the camera stands (`m2soft::still`).
const MARKS_WAIT: Duration = Duration::from_millis(500);
/// How far the CPU's rain reaches (world units) on a map whose weather does not fade with
/// distance; a fading one stops at its own fade distance.
const RAIN_REACH: i32 = 32 << 9;

#[derive(Clone)]
struct Opts {
    data: String,
    film: String,
    /// `--play`: a solo game of this map (tag id or part of its name) instead of a film.
    play: Option<String>,
    /// `--restore`: a saved game to restore and play on.
    restore: Option<String>,
    /// `--net-join HOST:PORT`: join this network game.
    net_join: Option<String>,
    /// `--net-name`: the player's name in a network game.
    net_name: String,
    /// `--menu-net-join ADDR`: the menus join ADDR by themselves (a test of the lobby).
    menu_net_join: Option<String>,
    /// `--menu-net-host PORT`: the menus host a game on PORT by themselves.
    menu_net_host: Option<u16>,
    /// `--menu-net-minutes N`: the hosting demo plays Body Count for N minutes.
    menu_net_minutes: Option<u16>,
    /// `--save-at`: quicksave this many seconds in.
    save_at: Option<f32>,
    /// `--seed-at`: print the sim's random seed once this tick has run.
    seed_at: Option<u32>,
    /// `--seed`: the solo game's seed (otherwise from the clock), to compare runs.
    seed: Option<u32>,
    /// `--look X,Y`: start the camera over this world point (engine units, as markers).
    look: Option<(i32, i32)>,
    difficulty: i16,
    seconds: Option<f32>,
    size: (u32, u32),
    /// `--marks`: blood, scorch marks and footprints on the ground.
    marks: bool,
    /// `--still`: the ground and the models are drawn once while the camera stands.
    still: bool,
    /// `--bot`: the bot plays, with the mouse and the keys.
    bot: bool,
    /// `--bot-wins N`: the bot's campaign ends after N levels won (0: goes on).
    bot_wins: u32,
    /// `--fast`: a tick a frame, as fast as the frames come.
    fast: bool,
    /// `--shots`: the ticks to save a picture after.
    shots: Vec<u32>,
    shot: String,
    team: Option<u8>,
    cache: Option<String>,
    /// Sprites through Maggie (the default) or copied by the CPU.
    cpu_sprites: bool,
    /// How the sprite images are laid out in Maggie textures.
    sprite_layout: m2soft::sprites::Layout,
    /// Landscape mip levels (Maggie's texSize | $10); off (the default) samples the full-size tiles.
    mip: bool,
    /// Fewer landscape triangles, keeping the ground within this height of the map's (`--lod`,
    /// in cells); None: the map's own triangles.
    lod: Option<f32>,
    /// Count the view's pixels the landscape leaves undrawn (`--cover-check`): the frame is
    /// cleared to magenta and read back.
    cover_check: bool,
    camera_demo: bool,
    play_demo: bool,
    /// `--key-at SECONDS:RAWKEY[:HOLD]`: keys pressed at those times, held HOLD seconds (0.1).
    keys_at: Vec<(f32, u8, f32)>,
    /// `--click-at SECONDS:X:Y[:R]`: left (or right) clicks at those times and screen pixels.
    clicks_at: Vec<(f32, i16, i16, u8)>,
    /// `--wheel-at SECONDS:NOTCHES`: the mouse wheel turned (positive away from the user).
    wheel_at: Vec<(f32, i8)>,
    log: Option<String>,
    /// Skip off-screen units and objects before making their sprites.
    cull: bool,
    /// Draw the interface.
    hud: bool,
    /// The score table as if its key were held.
    scores: bool,
    /// The map's sounds on Arne (`--no-sound` for none).
    sound: bool,
    /// `--menu`: the game's menus first; `--menu-demo` presses Return every two seconds.
    menu: bool,
    menu_demo: bool,
    menu_headless: bool,
    cutscene: Option<String>,
    progress: Option<String>,
    menu_click: (i16, i16),
    /// `--pause-at S`: open the pause menu S seconds into a level started from the menus.
    pause_at: Option<f32>,
    /// `--pause-click X,Y`: then click there two seconds later (testing without a keyboard).
    pause_click: Option<(i16, i16)>,
    /// What the campaign carries into a `--play` level (from the menus).
    carried: m2replay::Carried,
    /// `--win-after S` (testing): the level is won after S seconds, as a map's victory action.
    win_after: Option<f32>,
    /// The map's 3D models (`--models off` for none).
    models: bool,
    /// `--scenery`: the map's scenery sprites and fence strips.
    scenery: bool,
    /// `--weather`: the map's rain or snow.
    weather: bool,
    glow: bool,
    water: bool,
    shadows: bool,
    edge_scroll: bool,
    /// `--rain-draw maggie`: the drops as the client's quads, through Maggie (default: CPU lines).
    rain_maggie: bool,
    rain_near: bool,
    /// `--fog off`: no fog even where the map has some.
    fog_off: bool,
    /// `--fog-cell 8`.
    fog_cell8: bool,
    /// `--fog-keep off`: rasterise the fog's depths every frame.
    fog_keep: bool,
}

fn parse_args() -> Result<Opts, String> {
    let mut args = std::env::args().skip(1);
    let mut pos = Vec::new();
    let mut o = Opts {
        data: String::new(),
        film: String::new(),
        play: None,
        restore: None,
        net_join: None,
        net_name: "Apollo V4".into(),
        menu_net_join: None,
        menu_net_host: None,
        menu_net_minutes: None,
        save_at: None,
        seed_at: None,
        seed: None,
        look: None,
        difficulty: 2,
        seconds: None,
        size: (640, 480),
        marks: true,
        still: true,
        bot: false,
        bot_wins: 0,
        fast: false,
        shots: Vec::new(),
        shot: "m2view.ppm".into(),
        team: None,
        cache: None,
        cpu_sprites: false,
        sprite_layout: m2soft::sprites::Layout::Pages,
        mip: false,
        lod: Some(0.25),
        sound: true,
        menu: false,
        menu_demo: false,
        menu_headless: false,
        cutscene: None,
        progress: None,
        menu_click: (213, 235),
        pause_at: None,
        pause_click: None,
        carried: m2replay::Carried::default(),
        win_after: None,
        models: true,
        scenery: true,
        weather: true,
        glow: true,
        water: true,
        shadows: true,
        edge_scroll: true,
        rain_maggie: false,
        rain_near: false,
        fog_off: false,
        fog_cell8: false,
        fog_keep: true,
        cover_check: false,
        camera_demo: false,
        play_demo: false,
        keys_at: Vec::new(),
        clicks_at: Vec::new(),
        wheel_at: Vec::new(),
        log: None,
        cull: true,
        hud: true,
        scores: false,
    };
    while let Some(a) = args.next() {
        let mut val = |name: &str| args.next().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "--seconds" => o.seconds = Some(val("--seconds")?.parse().map_err(|_| "--seconds")?),
            "--size" => {
                let s = val("--size")?;
                let (w, h) = s.split_once('x').ok_or("--size needs WxH")?;
                o.size = (
                    w.parse().map_err(|_| "--size")?,
                    h.parse().map_err(|_| "--size")?,
                );
            }
            "--still" => {
                o.still = match val("--still")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--still on|off".into()),
                }
            }
            "--marks" => {
                o.marks = match val("--marks")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--marks on|off".into()),
                }
            }
            "--shot" => o.shot = val("--shot")?,
            "--shots" => {
                o.shots = val("--shots")?
                    .split(',')
                    .map(|t| t.parse().map_err(|e| format!("--shots: {e}")))
                    .collect::<Result<_, _>>()?;
                o.shots.sort_unstable();
            }
            "--cache" => o.cache = Some(val("--cache")?),
            "--cull" => {
                o.cull = match val("--cull")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--cull on|off".into()),
                }
            }
            "--hud" => {
                o.hud = match val("--hud")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--hud on|off".into()),
                }
            }
            "--scores" => {
                o.scores = match val("--scores")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--scores on|off".into()),
                }
            }
            "--log" => o.log = Some(val("--log")?),
            "--cover-check" => o.cover_check = true,
            "--camera-demo" => o.camera_demo = true,
            "--play-demo" => o.play_demo = true,
            "--key-at" => {
                let v = val("--key-at")?;
                let mut f = v.split(':');
                let bad = "--key-at SECONDS:RAWKEY[:HOLD]";
                let t = f.next().and_then(|t| t.parse().ok()).ok_or(bad)?;
                let k = f
                    .next()
                    .and_then(|k| u8::from_str_radix(k.trim_start_matches("0x"), 16).ok())
                    .ok_or(bad)?;
                let hold = match f.next() {
                    Some(h) => h.parse().map_err(|_| bad)?,
                    None => 0.1,
                };
                o.keys_at.push((t, k, hold));
            }
            "--wheel-at" => {
                let v = val("--wheel-at")?;
                let bad = "--wheel-at SECONDS:NOTCHES";
                let (t, n) = v.split_once(':').ok_or(bad)?;
                let t = t.parse().map_err(|_| bad)?;
                let n = n.parse().map_err(|_| bad)?;
                o.wheel_at.push((t, n));
            }
            "--click-at" => {
                let v = val("--click-at")?;
                let bad = "--click-at SECONDS:X:Y[:R]";
                let mut f = v.split(':');
                let t = f.next().and_then(|t| t.parse().ok()).ok_or(bad)?;
                let x = f.next().and_then(|t| t.parse().ok()).ok_or(bad)?;
                let y = f.next().and_then(|t| t.parse().ok()).ok_or(bad)?;
                let button = match f.next() {
                    None => 0,
                    Some("R") => 1,
                    Some(_) => return Err(bad.into()),
                };
                o.clicks_at.push((t, x, y, button));
            }
            "--no-sound" => o.sound = false,
            "--models" => {
                o.models = match val("--models")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--models on|off".into()),
                }
            }
            "--scenery" => {
                o.scenery = match val("--scenery")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--scenery on|off".into()),
                }
            }
            "--fog" => {
                o.fog_off = match val("--fog")?.as_str() {
                    "engine" => false,
                    "off" => true,
                    _ => return Err("--fog engine|off".into()),
                }
            }
            "--ammx" => match val("--ammx")?.as_str() {
                "auto" => {}
                "off" => m2soft::set_ammx(m2soft::Ammx::None),
                _ => return Err("--ammx auto|off".into()),
            },
            "--shadow-ammx" => {
                let on = match val("--shadow-ammx")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--shadow-ammx on|off".into()),
                };
                m2soft::glow::AMMX_DARKEN.store(on, std::sync::atomic::Ordering::Relaxed);
            }
            "--fog-keep" => {
                o.fog_keep = match val("--fog-keep")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--fog-keep on|off".into()),
                }
            }
            "--fog-cell" => {
                o.fog_cell8 = match val("--fog-cell")?.as_str() {
                    "4" => false,
                    "8" => true,
                    _ => return Err("--fog-cell 4|8".into()),
                }
            }
            "--rain" => {
                o.rain_near = match val("--rain")?.as_str() {
                    "field" => false,
                    "near" => true,
                    _ => return Err("--rain field|near".into()),
                }
            }
            "--rain-draw" => {
                o.rain_maggie = match val("--rain-draw")?.as_str() {
                    "cpu" => false,
                    "maggie" => true,
                    _ => return Err("--rain-draw cpu|maggie".into()),
                }
            }
            "--shadows" => {
                o.shadows = match val("--shadows")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--shadows on|off".into()),
                }
            }
            "--edge-scroll" => {
                o.edge_scroll = match val("--edge-scroll")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--edge-scroll on|off".into()),
                }
            }
            "--water" => {
                o.water = match val("--water")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--water on|off".into()),
                }
            }
            "--glow" => {
                o.glow = match val("--glow")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--glow on|off".into()),
                }
            }
            "--weather" => {
                o.weather = match val("--weather")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--weather on|off".into()),
                }
            }
            "--menu" => o.menu = true,
            "--cutscene" => o.cutscene = Some(val("--cutscene")?),
            "--progress" => o.progress = Some(val("--progress")?),
            "--win-after" => {
                o.win_after = Some(
                    val("--win-after")?
                        .parse()
                        .map_err(|_| "--win-after SECONDS")?,
                );
            }
            "--pause-at" => {
                o.pause_at = Some(
                    val("--pause-at")?
                        .parse()
                        .map_err(|_| "--pause-at takes seconds")?,
                );
            }
            "--pause-click" => {
                let v = val("--pause-click")?;
                let (x, y) = v.split_once(',').ok_or("--pause-click takes X,Y")?;
                o.pause_click = Some((
                    x.parse().map_err(|_| "--pause-click takes X,Y")?,
                    y.parse().map_err(|_| "--pause-click takes X,Y")?,
                ));
            }
            "--menu-click" => {
                let v = val("--menu-click")?;
                let (x, y) = v.split_once(',').ok_or("--menu-click X,Y")?;
                o.menu_click = (
                    x.parse().map_err(|_| "--menu-click X,Y")?,
                    y.parse().map_err(|_| "--menu-click X,Y")?,
                );
                o.menu = true;
                o.menu_demo = true;
            }
            "--menu-headless" => {
                o.menu = true;
                o.menu_demo = true;
                o.menu_headless = true;
            }
            "--bot" => {
                o.bot = true;
                o.menu_demo = true;
            }
            "--bot-wins" => {
                o.bot_wins = val("--bot-wins")?.parse().map_err(|_| "--bot-wins N")?;
            }
            "--fast" => o.fast = true,
            "--menu-demo" => {
                o.menu = true;
                o.menu_demo = true;
            }
            "--lod" => {
                let v = val("--lod")?;
                o.lod = match v.as_str() {
                    "off" => None,
                    _ => Some(v.parse().map_err(|_| "--lod off|HEIGHT")?),
                }
            }
            "--mip" => {
                o.mip = match val("--mip")?.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("--mip on|off".into()),
                }
            }
            "--sprites" => {
                o.cpu_sprites = match val("--sprites")?.as_str() {
                    "maggie" => false,
                    "cpu" => true,
                    _ => return Err("--sprites maggie|cpu".into()),
                }
            }
            "--sprite-layout" => {
                o.sprite_layout = match val("--sprite-layout")?.as_str() {
                    "pages" => m2soft::sprites::Layout::Pages,
                    "own" => m2soft::sprites::Layout::Own,
                    "mixed" => m2soft::sprites::Layout::Mixed,
                    _ => return Err("--sprite-layout pages|own|mixed".into()),
                }
            }
            "--team" => o.team = Some(val("--team")?.parse().map_err(|_| "--team")?),
            "--play" => o.play = Some(val("--play")?),
            "--restore" => o.restore = Some(val("--restore")?),
            "--net-join" => o.net_join = Some(val("--net-join")?),
            "--net-name" => o.net_name = val("--net-name")?,
            "--menu-net-host" => {
                o.menu_net_host = Some(
                    val("--menu-net-host")?
                        .parse()
                        .map_err(|_| "--menu-net-host: a port number")?,
                );
                o.menu = true;
            }
            "--menu-net-minutes" => {
                o.menu_net_minutes = Some(
                    val("--menu-net-minutes")?
                        .parse()
                        .map_err(|_| "--menu-net-minutes: a number of minutes")?,
                );
            }
            "--menu-net-join" => {
                o.menu_net_join = Some(val("--menu-net-join")?);
                o.menu = true;
            }
            "--look" => {
                let v = val("--look")?;
                let (x, y) = v.split_once(',').ok_or("--look X,Y")?;
                o.look = Some((
                    x.trim().parse().map_err(|_| "--look X,Y")?,
                    y.trim().parse().map_err(|_| "--look X,Y")?,
                ));
            }
            "--seed" => o.seed = Some(val("--seed")?.parse().map_err(|_| "--seed")?),
            "--seed-at" => {
                o.seed_at = Some(val("--seed-at")?.parse().map_err(|_| "--seed-at")?);
            }
            "--save-at" => {
                o.save_at = Some(val("--save-at")?.parse().map_err(|_| "--save-at")?);
            }
            "--difficulty" => {
                o.difficulty = val("--difficulty")?
                    .parse()
                    .map_err(|_| "--difficulty 0-4")?
            }
            _ => pos.push(a),
        }
    }
    let usage = "usage: m2view DATA_DIR (FILM | --play MAP [--difficulty N] | --restore SAVE | --net-join HOST:PORT [--net-name NAME] | --menu | --cutscene NAME) [--seconds N] [--size WxH] [--shot OUT.ppm] [--team N] [--cache DIR|off] [--sprites maggie|cpu] [--mip on|off] [--lod off|HEIGHT] [--cover-check] [--camera-demo] [--cull on|off] [--weather on|off] [--hud on|off] [--scores on|off] [--log FILE]";
    let want = if o.play.is_some()
        || o.restore.is_some()
        || o.net_join.is_some()
        || o.menu
        || o.cutscene.is_some()
    {
        1
    } else {
        2
    };
    if pos.len() != want {
        return Err(usage.into());
    }
    let mut pos = pos.into_iter();
    o.data = pos.next().unwrap_or_default();
    o.film = pos.next().unwrap_or_default();
    Ok(o)
}

/// The display: a SAGA screen on the 68k, nothing elsewhere. The frames are drawn in place: three
/// of them, so the one being drawn is neither shown nor waiting to be.
#[cfg(target_arch = "m68k")]
mod screen {
    use m2soft::fast::Frame16;

    unsafe extern "C" {
        fn v4_screen_open(w: i32, h: i32, mode: u32, first: *const u16) -> i32;
        fn v4_screen_show(frame: *const u16);
        fn v4_screen_poll() -> u32;
        fn v4_screen_event(e: *mut crate::input::Event) -> i32;
        fn v4_screen_close();
        fn v4_screen_pointer(visible: i32);
        fn v4_screen_set_pointer(
            image: *const u32,
            palette: *const u32,
            colours: i32,
            mask: *const u16,
            hot_x: i32,
            hot_y: i32,
        );
    }

    /// The pointer every screen shows from now on (the system's until this is called).
    pub fn set_pointer(p: &crate::pointer::PointerImage) {
        // SAFETY: v4screen.c copies all of it.
        unsafe {
            v4_screen_set_pointer(
                p.image.as_ptr(),
                p.palette.as_ptr(),
                p.palette.len() as i32,
                p.mask.as_ptr(),
                p.hot.0,
                p.hot.1,
            )
        }
    }

    pub struct Screen;

    impl Screen {
        /// `first` is shown until the first `present` (and must outlive the screen).
        pub fn open(first: &Frame16) -> Result<Self, String> {
            let (w, h) = (first.width, first.screen_height());
            // SAFETY: plain calls into v4screen.c; the frame outlives the screen (`run`).
            match unsafe { v4_screen_open(w as i32, h as i32, 0, first.screen_pixels().as_ptr()) } {
                0 => Ok(Self),
                e => Err(format!("no {w}x{h} 16-bit screen (step {e})")),
            }
        }

        /// Show `frame` from the next vertical blank. It must outlive the screen and not be
        /// drawn into until two other frames have been presented after it.
        pub fn present(&mut self, frame: &Frame16) {
            // SAFETY: as in `open`.
            unsafe { v4_screen_show(frame.screen_pixels().as_ptr()) }
        }

        /// Bit 0: quit (F10, RAM:m2quit); bit 1: screenshot; bit 2: Esc.
        pub fn poll(&mut self) -> u32 {
            // SAFETY: as in `open`.
            unsafe { v4_screen_poll() }
        }

        /// Shows the pointer (hidden by default): the game's arrow once `set_pointer` has run.
        pub fn show_pointer(&mut self) {
            // SAFETY: as in `open`.
            unsafe { v4_screen_pointer(1) }
        }

        /// The next key, pointer or button event queued by `poll`.
        pub fn event(&mut self) -> Option<crate::input::Event> {
            let mut e = crate::input::Event::default();
            // SAFETY: as in `open`; `e` is a `v4_event`.
            (unsafe { v4_screen_event(&mut e) } != 0).then_some(e)
        }
    }

    impl Drop for Screen {
        fn drop(&mut self) {
            // SAFETY: as in `open`; it restores the system's display.
            unsafe { v4_screen_close() }
        }
    }
}

#[cfg(not(target_arch = "m68k"))]
mod screen {
    use m2soft::fast::Frame16;

    pub fn set_pointer(_p: &crate::pointer::PointerImage) {}

    pub struct Screen;

    impl Screen {
        pub fn open(_first: &Frame16) -> Result<Self, String> {
            Ok(Self)
        }
        pub fn present(&mut self, _frame: &Frame16) {}
        pub fn poll(&mut self) -> u32 {
            0
        }
        pub fn event(&mut self) -> Option<crate::input::Event> {
            None
        }
        pub fn show_pointer(&mut self) {}
    }

    // As the 68k's, so that closing the screen reads the same in `run`.
    impl Drop for Screen {
        fn drop(&mut self) {}
    }
}

/// `pixels` (RGB565) darkened toward black by `alpha` (0 none, 1 black), as the client's
/// screen fade.
fn fade_to_black(pixels: &mut [u16], alpha: f32) {
    if alpha >= 1.0 {
        pixels.fill(0);
        return;
    }
    let k = ((1.0 - alpha) * 32.0) as u32;
    for p in pixels {
        let v = u32::from(*p);
        let rb = (((v & 0xf81f) * k) >> 5) & 0xf81f;
        let g = (((v & 0x07e0) * k) >> 5) & 0x07e0;
        *p = (rb | g) as u16;
    }
}

/// The static scenery's shadows on the ground (trees, stumps), as the client paints them into
/// the landscape at map load.
fn scenery_shadows(game: &m2replay::Game, sprites: &SpriteManager) -> Vec<ObjectShadow> {
    let animator = SceneryAnimator::new(
        &game.mesh,
        &sprites.scenery_objects,
        &sprites.scenery_visuals,
    );
    let view = SceneryView {
        camera: (0, 0),
        animator: &animator,
        history_shape: false,
    };
    let (_, _, shadows) = generate_scenery_billboards_with_options(
        &game.mesh,
        sprites,
        mandrake_sprites::media::local_time(game.sim.current_tick),
        view,
        SceneryPart::Static,
        false,
        true,
    );
    shadows
}

/// The map's static scenery billboards and connector strips (the client's
/// `refresh_static_scenery`).
fn static_scenery(
    game: &m2replay::Game,
    sprites: &SpriteManager,
    animator: &SceneryAnimator,
) -> Vec<mandrake_view::billboard::BillboardInstance> {
    let t = Instant::now();
    let view = SceneryView {
        camera: (0, 0),
        animator,
        history_shape: false,
    };
    let (mut b, _, _) = generate_scenery_billboards_with_options(
        &game.mesh,
        sprites,
        mandrake_sprites::media::local_time(game.sim.current_tick),
        view,
        SceneryPart::Static,
        false,
        false,
    );
    b.extend(generate_connector_billboards(
        &game.mesh,
        &game.connectors,
        sprites,
    ));
    println!(
        "scenery: {} static billboards in {} ms",
        b.len(),
        t.elapsed().as_millis()
    );
    b
}

/// The static scenery in blocks of 24 by 24 cells, for the per-frame on-screen test: each block's
/// box (centre and half size) around its sprites' positions, and each sprite's block.
struct SceneryBlocks {
    boxes: Vec<([f32; 3], [f32; 3])>,
    of: Vec<u16>,
}

#[derive(Clone, Copy)]
enum BlockState {
    In,
    Out,
    Edge,
}

impl SceneryBlocks {
    fn new(sprites: &[mandrake_view::billboard::BillboardInstance]) -> Self {
        let mut index = std::collections::BTreeMap::new();
        let mut bounds: Vec<([f32; 3], [f32; 3])> = Vec::new();
        let of = sprites
            .iter()
            .map(|b| {
                let p = b.position;
                let key = ((p[0] / 24.0).floor() as i32, (p[2] / 24.0).floor() as i32);
                let k = *index.entry(key).or_insert_with(|| {
                    bounds.push((p, p));
                    bounds.len() - 1
                });
                let (lo, hi) = &mut bounds[k];
                for i in 0..3 {
                    lo[i] = lo[i].min(p[i]);
                    hi[i] = hi[i].max(p[i]);
                }
                k.min(usize::from(u16::MAX)) as u16
            })
            .collect();
        let boxes = bounds
            .iter()
            .map(|(lo, hi)| {
                let mut c = [0.0; 3];
                let mut e = [0.0; 3];
                for i in 0..3 {
                    c[i] = (lo[i] + hi[i]) * 0.5;
                    e[i] = (hi[i] - lo[i]) * 0.5;
                }
                (c, e)
            })
            .collect();
        Self { boxes, of }
    }

    /// Each block: all its sprites are near the screen, none are, or each must be tested.
    /// `near_screen` is an intersection of five half-spaces of the position (w > 0,
    /// |x| <= 1.3 w, -1.8 w <= y <= 1.05 w in clip space). Each is a plane in world space, so a
    /// box lies wholly inside all five (In) or wholly outside one (Out) when its centre's distance
    /// clears the box's extent along that plane's normal; otherwise it is on an edge. The margins
    /// are kept strict, so a box at exactly a boundary is tested per sprite.
    fn states(&self, vp: &mandrake_view::camera::Mat4, out: &mut Vec<BlockState>) {
        let m = &vp.cols;
        let row = |r: usize| [m[0][r], m[1][r], m[2][r], m[3][r]];
        let (x, y, w) = (row(0), row(1), row(3));
        // f(p) = g . (p, 1) > 0 means the position fails that half-space.
        let mut planes = [[0.0f32; 4]; 5];
        for i in 0..4 {
            planes[0][i] = -w[i];
            planes[1][i] = x[i] - 1.3 * w[i];
            planes[2][i] = -x[i] - 1.3 * w[i];
            planes[3][i] = y[i] - 1.05 * w[i];
            planes[4][i] = -y[i] - 1.8 * w[i];
        }
        out.clear();
        out.reserve(self.boxes.len());
        for &(c, e) in &self.boxes {
            let mut state = BlockState::In;
            for g in &planes {
                let mid = g[0] * c[0] + g[1] * c[1] + g[2] * c[2] + g[3];
                let ext = g[0].abs() * e[0] + g[1].abs() * e[1] + g[2].abs() * e[2];
                if mid - ext > 0.0 {
                    state = BlockState::Out;
                    break;
                }
                if mid + ext >= 0.0 {
                    state = BlockState::Edge;
                }
            }
            out.push(state);
        }
    }
}

/// Moves the observer (keeping its height, facing and pitch) so that its view centre is `target`.
fn aim_observer(obs: &mut mandrake_view::camera::ObserverController, target: [f32; 3]) {
    let (eye, elevation) = obs.eye_and_elevation();
    let horiz = (eye[1] - target[1]).max(0.5) / elevation.tan().max(1e-3);
    obs.origin[0] = target[0] + horiz * obs.yaw.sin();
    obs.origin[2] = target[2] + horiz * obs.yaw.cos();
}

/// Where the camera looks: the middle of the followed team's units, eased towards.
struct Follow {
    team: u8,
    target: Option<[f32; 3]>,
}

impl Follow {
    fn update(&mut self, sim: &m2replay::Simulation) {
        let (mut sum, mut n) = ([0.0f32; 3], 0u32);
        for u in sim.units.values().filter(|u| u.team == self.team) {
            sum[0] += u.position.x.to_f32();
            sum[1] += u.position.y.to_f32();
            sum[2] += u.position.z.to_f32();
            n += 1;
        }
        if n == 0 {
            return;
        }
        let aim = sum.map(|s| s / n as f32);
        self.target = Some(match self.target {
            None => aim,
            Some(t) => [0, 1, 2].map(|i| t[i] + (aim[i] - t[i]) * 0.08),
        });
    }
}

/// A decoded sprite set's images, ready for drawing: Maggie pages (cached under `cache` when
/// given) or RGB565 images for the CPU. Indexed by frame (a billboard's layer).
enum SpriteSource {
    Cpu(SpriteStore),
    Maggie(SpritePages),
}

/// The sprite set's images for the texture store.
struct BuiltImages<'a>(&'a SpriteAtlasBuilder);

impl m2soft::sprites::Images for BuiltImages<'_> {
    fn sizes(&self) -> Vec<(u32, u32)> {
        (0..self.0.image_count())
            .map(|i| self.0.image_size(i))
            .collect()
    }

    fn key(&self, key: &mut m2soft::sprites::Key) {
        for (i, (w, h)) in self.sizes().into_iter().enumerate() {
            key.mix(w);
            key.mix(h);
            key.bytes(&self.0.image_texels(i));
        }
    }

    /// A set a collection and palette: the sprites of one unit in one colouring.
    fn sets(&self) -> Option<Vec<(u64, Vec<usize>)>> {
        use m2soft::sprites::Key;
        use mandrake_sprites::decode::StoredImage;
        let stored = self.0.stored.as_ref()?;
        let sum = |bytes: &[u8]| {
            let mut k = Key::default();
            k.bytes(bytes);
            k.finish()
        };
        // Many images share a bitmap or a palette: each is read once, known by its address.
        let mut sums = std::collections::HashMap::new();
        let mut shared = |bytes: &[u8]| {
            *sums
                .entry((bytes.as_ptr(), bytes.len()))
                .or_insert_with(|| sum(bytes))
        };
        let mut sets = std::collections::BTreeMap::<_, (Key, Vec<usize>)>::new();
        for (i, img) in stored.iter().enumerate() {
            let set = match img {
                StoredImage::Decoded(_) => None,
                StoredImage::Bitmap(b) => Some((b.coll_id, shared(b.palette.as_flattened()))),
            };
            let (key, which) = sets.entry(set).or_default();
            which.push(i);
            let (w, h) = self.0.image_size(i);
            key.mix(w);
            key.mix(h);
            match img {
                StoredImage::Decoded(img) => key.bytes(img.as_raw()),
                StoredImage::Bitmap(b) => {
                    key.mix(b.frame.flags.into());
                    let pixels = shared(&b.frame.pixels);
                    pixels.into_iter().for_each(|w| key.mix(w));
                    for &p in &*b.frame.wide_pixels {
                        key.mix(p.into());
                    }
                    for &c in b.color_table.as_flattened() {
                        key.mix(c.into());
                    }
                }
            }
        }
        let sets = sets.into_iter().map(|(set, (mut key, which))| {
            if let Some((_, palette)) = set {
                palette.into_iter().for_each(|w| key.mix(w));
            }
            let [a, b] = key.finish();
            (u64::from(a) << 32 | u64::from(b), which)
        });
        Some(sets.collect())
    }

    fn texels(&self, i: usize) -> std::borrow::Cow<'_, [u8]> {
        self.0.image_texels(i)
    }
}

impl SpriteSource {
    fn new(
        builder: &SpriteAtlasBuilder,
        cpu: bool,
        layout: m2soft::sprites::Layout,
        cache: Option<&Path>,
    ) -> Self {
        let frames = builder
            .frame_refs
            .iter()
            .map(|f| f.image_index as u32)
            .collect();
        if cpu {
            Self::Cpu(SpriteStore::new(
                (0..builder.image_count()).map(|i| {
                    let (w, h) = builder.image_size(i);
                    (w, h, builder.image_texels(i))
                }),
                frames,
            ))
        } else {
            Self::Maggie(SpritePages::build_as(
                &BuiltImages(builder),
                frames,
                cache,
                layout,
            ))
        }
    }

    fn sprites(&self) -> Sprites<'_> {
        match self {
            Self::Cpu(s) => Sprites::Cpu(s),
            Self::Maggie(p) => Sprites::Maggie(p),
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Cpu(s) => format!(
                "{} images for the CPU, {} KB",
                s.image_count(),
                s.bytes() / 1024
            ),
            Self::Maggie(p) => format!(
                "{} Maggie textures{}, {} KB, {} images too big",
                p.page_count(),
                if p.from_cache { " from the cache" } else { "" },
                p.bytes() / 1024,
                p.unplaced()
            ),
        }
    }
}

/// Start-up trace for platforms where m2view crashes before it can report (ApolloOS): each step
/// appends a line and closes the file, as AROS keeps a file's writes until it is closed. Each line
/// starts with the seconds since the first.
static TRACE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Delivers Maggie's pending span tails into its sink when dropped (`m2soft::maggie::flush_tails`).
struct MaggieTails;

impl Drop for MaggieTails {
    fn drop(&mut self) {
        m2soft::maggie::flush_tails();
    }
}

pub(crate) fn trace(step: &str) {
    if let Some(path) = TRACE.get() {
        use std::io::Write;
        static FIRST: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let at = FIRST.get_or_init(Instant::now).elapsed().as_secs_f32();
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            #[cfg(target_arch = "m68k")]
            {
                unsafe extern "C" {
                    fn __amiga_rt_avail(largest: i32) -> u32;
                }
                unsafe extern "C" {
                    fn __amiga_rt_stack_untouched() -> u32;
                    fn __amiga_rt_heap_stats(live: *mut u32, pools: *mut u32);
                }
                let (mut live, mut pools) = (0u32, 0u32);
                // SAFETY: the runtime writes two counters it keeps.
                unsafe { __amiga_rt_heap_stats(&mut live, &mut pools) };
                // SAFETY: AvailMem through the runtime; no arguments to get wrong.
                let (free, largest) = unsafe { (__amiga_rt_avail(0), __amiga_rt_avail(1)) };
                // SAFETY: reads the task's own stack below the stack pointer.
                let spare = unsafe { __amiga_rt_stack_untouched() };
                let _ = writeln!(
                    f,
                    "{at:7.2} {step} (free {} KB, largest {} KB, heap live {} KB, pools {} KB, stack untouched {} KB)",
                    free >> 10,
                    largest >> 10,
                    live >> 10,
                    pools >> 10,
                    spare >> 10
                );
            }
            #[cfg(not(target_arch = "m68k"))]
            let _ = writeln!(f, "{at:7.2} {step}");
        }
    }
}

/// The console's lines about the players after a tick: chat, who left, alliances (the client's
/// `chat_line`, `net_console_line` and `alliance_lines`).
fn console_lines(
    sim: &mut Simulation,
    hud: &mut mandrake_hud::hud::Hud,
    names: &[(mandrake_session::Text, mandrake_session::Text)],
    chats: Vec<(i16, u16, Vec<u8>)>,
    left: Vec<usize>,
) {
    let now = mandrake_sprites::media::local_time(sim.current_tick);
    for player in left {
        let name = names.get(player).map(|n| n.0.0.clone()).unwrap_or_default();
        let line = net_line(hud, net_lines::STRING_PLAYER_LEFT, &name);
        println!("console: {}", String::from_utf8_lossy(&line));
        hud.console_lines.cputs(-1, &line, now);
    }
    for (sender, flags, text) in chats {
        let (shown, sound) = net_lines::chat_shown(sim, sender, flags);
        println!(
            "chat from player {sender}{}: {}",
            if shown { "" } else { " (another team's)" },
            String::from_utf8_lossy(&text)
        );
        if shown {
            hud.append_chat(sender, &text, flags & 1 != 0, now);
            sim.engine.game.game_sound_requests.extend(sound);
        }
    }
    if !sim.engine.alliance_changes.is_empty() {
        for (_, line) in net_lines::take_alliance_lines(sim, hud.alliance_strings(), names) {
            if let Some(line) = line {
                println!("console: {}", String::from_utf8_lossy(&line));
                hud.console_lines.cputs(-1, &line, now);
            }
        }
    }
}

/// A line of the game's networking strings, with `arg` for its `%s`.
fn net_line(hud: &mandrake_hud::hud::Hud, index: usize, arg: &[u8]) -> Vec<u8> {
    let strings = hud
        .tags_lookup()
        .get(
            mandrake_common::FourCC(*b"stli"),
            mandrake_common::FourCC(*b"inmn"),
        )
        .map(|d| mandrake_hud::unit_info::string_list(&d))
        .unwrap_or_default();
    net_lines::networking_string(&strings, index, arg)
}

/// How long the level stays up, saying so, after a network game's host has gone.
const HOST_GONE_HOLD: Duration = Duration::from_secs(4);

/// The popups' clock (the game speed and preset popups): 30 a second of real time, as the
/// client's input polls.
fn popup_now(start: Instant) -> i32 {
    (start.elapsed().as_nanos() / TICK.as_nanos()) as i32
}

/// How a played level ended: what the debriefing shows and who survives into the next.
pub struct LevelEnd {
    pub report: mandrake_session::PostgameReport,
    pub veterans: Vec<mandrake_rec::header::MonsterInitializer>,
    pub rankings: Vec<mandrake_sim::statistics::PermanentRanking>,
}

/// The level's carnage report (printed, as the client does) and who carries on.
fn finish_level(
    data: &Path,
    sim: &mandrake_sim::Simulation,
    map: &str,
    alternative_next_level: bool,
    names: &[(mandrake_session::Text, mandrake_session::Text)],
) -> LevelEnd {
    let files = mandrake_tag::engine_interface_tag_files(data, &[]);
    let lookup = files
        .complete()
        .then(|| mandrake_tag::TagLookup::open(&files));
    let end = sim.game_end().unwrap_or(mandrake_sim::game_state::GameEnd {
        tick: sim.current_tick as i32,
        winner: -1,
        code: 0,
    });
    let (report, printed) = mandrake_hud::carnage_report::print_to(
        &mut std::io::stdout().lock(),
        sim,
        map,
        end,
        alternative_next_level,
        lookup.as_ref(),
        names,
    );
    if let Err(e) = printed {
        println!("the carnage report wasn't printed: {e}");
    }
    LevelEnd {
        report,
        veterans: sim.monster_initializers(),
        rankings: sim.permanent_rankings(),
    }
}

/// Plays the film or level of `o`; for a level that reached its end, how it ended.
/// How a level ended.
enum Outcome {
    Ended(Box<LevelEnd>),
    /// Quit Mission or Restart Level in the pause menu: the menus take over.
    Dropped,
    Quit,
}

/// `menus`: the level was started from the menus, whose session gets Esc (the pause menu) and
/// draws its dialogs over the game.
fn run(
    o: Opts,
    mut menus: Option<&mut menu::Menus>,
    net_start: Option<net::NetStart>,
) -> Result<Outcome, String> {
    trace("start");
    // A network game: started from the menus' lobby, or joined (and started by its host) before
    // anything else is loaded.
    let joined = match (net_start, &o.net_join) {
        (Some(s), _) => Some(s),
        (None, Some(address)) => Some(net::join(address, &o.net_name, Duration::from_secs(600))?),
        (None, None) => None,
    };
    // A game the player plays (a map, a saved game restored, a network game), not a film.
    let live = o.play.is_some() || o.restore.is_some() || joined.is_some();
    let film = if live {
        Vec::new()
    } else {
        std::fs::read(&o.film).map_err(|e| format!("{}: {e}", o.film))?
    };
    trace("film read");
    let save = match &o.restore {
        Some(path) => Some(std::fs::read(path).map_err(|e| format!("{path}: {e}"))?),
        None => None,
    };
    let mut solo_mesh = None;
    let mut restore = None;
    // The players' and teams' names for the carnage report and the postgame, from the film's (or
    // the network game's) header, as the client's.
    let mut report_names = mandrake_session::films::read_header(&film)
        .map(mandrake_session::films::player_names)
        .unwrap_or_default();
    let mut game = match &o.play {
        _ if joined.is_some() => {
            let header = joined
                .as_ref()
                .map(net::NetStart::film_header)
                .unwrap_or_default();
            let role = if joined.as_ref().is_some_and(|j| j.host) {
                mandrake_sim::net_game::NetRole::Host
            } else {
                mandrake_sim::net_game::NetRole::Joiner
            };
            if let Some(h) = mandrake_session::films::read_header(&header) {
                report_names = mandrake_session::films::player_names(h);
            }
            m2replay::load_network(Path::new(&o.data), &header, role)?
        }
        _ if save.is_some() => {
            let saved =
                m2replay::load_saved(Path::new(&o.data), save.as_deref().unwrap_or_default())?;
            restore = Some((saved.end_tick, saved.header));
            saved.game
        }
        Some(map) => {
            let data = Path::new(&o.data);
            let maps = m2replay::maps(data);
            let wanted = map.to_lowercase();
            let found = maps
                .iter()
                .find(|(id, _)| id.to_string().trim() == map.trim())
                .or_else(|| {
                    maps.iter()
                        .find(|(_, name)| name.to_lowercase().contains(&wanted))
                });
            let Some((mesh, name)) = found else {
                let list: Vec<String> = maps.iter().map(|(id, n)| format!("{id} {n}")).collect();
                return Err(format!("no map {map:?}; the maps:\n{}", list.join("\n")));
            };
            println!("map {mesh} \"{name}\"");
            let seed = o.seed.unwrap_or_else(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(1, |d| d.as_millis() as u32)
            });
            solo_mesh = Some(*mesh);
            m2replay::load_solo(data, *mesh, o.difficulty, seed, o.carried.clone())?
        }
        None => m2replay::load(Path::new(&o.data), &film)?,
    };
    trace("game loaded");
    let mut net = joined.map(net::Net::new);
    let (mut net_over_told, mut net_done) = (false, false);
    // What the replayed part of a restored game left on the ground.
    let mut old_marks = Vec::new();
    if let Some((end, header)) = &restore {
        let t = Instant::now();
        let mut r = m2replay::Restore::new(*end, header.as_ref());
        match menus.as_deref_mut() {
            // From the menus: their "Restoring" dialog and progress bar, on a screen of its own
            // (the game's opens once the level is set up), between slices of the replay.
            Some(m) => {
                let mut frames: [Frame16; 3] = [0; 3].map(|_| Frame16::new(640, 480));
                frames[2].clear();
                let mut display = Screen::open(&frames[2])?;
                let mut k = 0;
                loop {
                    let done = r.step(&mut game.sim, Some(Duration::from_millis(100)));
                    m.restoring_frame(game.sim.current_tick, &mut frames[k]);
                    display.present(&frames[k]);
                    k = (k + 1) % 3;
                    if done {
                        break;
                    }
                }
                drop(display);
                m.restored();
            }
            None => while !r.step(&mut game.sim, None) {},
        }
        let ticks = r.ticks;
        old_marks = std::mem::take(&mut r.marks);
        println!(
            "restored to tick {}, seed {:#x} ({ticks} ticks replayed in {} ms)",
            game.sim.current_tick,
            game.sim.rng.state,
            t.elapsed().as_millis()
        );
        trace("game restored");
    }
    // The game's film so far, which a saved game is made of.
    let rec = match (&save, solo_mesh) {
        (Some(save), _) => save::LiveRec::restored(&mut game.sim, save),
        (None, Some(mesh)) => Some(save::LiveRec::solo(&mut game.sim, mesh, o.difficulty)),
        (None, None) => None,
    };
    let cache = match o.cache.as_deref() {
        Some("off") => None,
        Some(d) => Some(Path::new(d).to_path_buf()),
        None => Some(Path::new(&o.data).join("m2cache")),
    };
    if let Some(d) = &cache {
        let _ = std::fs::create_dir_all(d);
    }
    trace("cache folder ready");
    let mut animated_models = Vec::new();
    let mut model_scene = o.models.then(|| {
        let t = Instant::now();
        let (scene, animated, line) = models::load(
            Path::new(&o.data),
            &game.small,
            Some(&game.large),
            &game.mesh,
            o.size,
            cache.as_deref(),
        );
        println!(
            "models {} ms: {line}, {} animated",
            t.elapsed().as_millis(),
            animated.len()
        );
        animated_models = animated;
        scene
    });
    trace("models ready");
    // In a game, the interface collection: the order flags' sprites and the selection colours.
    let interface = live.then_some(()).and_then(|()| {
        let plugins: Vec<&str> = game.plugins.iter().map(String::as_str).collect();
        let tags =
            mandrake_tag::TagLookup::open(&mandrake_tag::engine_interface_tag_files_with_options(
                Path::new(&o.data),
                &plugins,
                None,
                None,
            ));
        tags.get(
            mandrake_common::FourCC::new(*b".256"),
            mandrake_tag::interface::STANDARD_INTERFACE_COLLECTION,
        )
        .and_then(|data| mandrake_tag::CollectionTag::from_bytes(&data).ok())
    });
    let t2 = Instant::now();
    let (set, builder) = SpriteSet::build(
        SpriteAtlasBuilder::deferred(),
        &game.small,
        Some(&game.large),
        &game.mesh,
        &game.connectors,
        interface.as_ref(),
        Some(&EngineDeathGroups::of(&game.sim.engine)),
        mons_postprocess_of(&game.sim),
        &game.scenery.team_colours,
        false,
        &[],
    );
    let t_decode = t2.elapsed().as_millis();
    trace("sprite set built");
    let store = SpriteSource::new(&builder, o.cpu_sprites, o.sprite_layout, cache.as_deref());
    // Smoke and other soft images, blended by the CPU (Maggie cannot blend).
    trace("sprite textures ready");
    let soft = m2soft::blend::SoftSprites::new(
        (0..builder.image_count()).map(|i| {
            let (w, h) = builder.image_size(i);
            let soft = match builder.stored.as_ref().map(|s| &s[i]) {
                Some(mandrake_sprites::decode::StoredImage::Bitmap(b)) => b.has_soft_alpha(),
                _ => true,
            };
            let texels = if soft {
                builder.image_texels(i)
            } else {
                (&[][..]).into()
            };
            (w, h, texels)
        }),
        builder
            .frame_refs
            .iter()
            .map(|f| f.image_index as u32)
            .collect(),
    );
    println!(
        "soft sprites: {} images, {} KB",
        soft.count(),
        soft.bytes() / 1024
    );
    trace("sprite pages ready");
    let mut sprites = SpriteManager {
        set,
        atlas: Box::new(builder.frame_table()),
        team_cache_atlas: None,
    };
    sprites.set.scenery_objects = std::mem::take(&mut game.scenery);
    let weather = o.weather && game.sim.engine.particles.is_some();
    {
        // Picking the ground, the weather's view region and the map's tint (night) need the
        // map's media, as the client loads it (startup.rs).
        let t = Instant::now();
        sprites.set.scenery_objects.media = Some(std::sync::Arc::new(
            mandrake_sprites::media::MapMedia::load(
                &game.mesh_data,
                &game.mesh,
                &[&game.large, &game.small],
            ),
        ));
        println!("map media {} ms", t.elapsed().as_millis());
    }
    let fog = {
        let f = game.mesh.landscape_shading.fog;
        let fog = (!o.fog_off)
            .then(|| m2soft::fog::Fog::new(f.color, f.density()))
            .flatten();
        println!(
            "map fog: colour {:?}, density {}{}",
            f.color,
            f.density(),
            if fog.is_some() { "" } else { " (not drawn)" }
        );
        fog
    };
    if live {
        // The selection frames' and bars' colours (the client's interface_setup.rs).
        sprites.set.interface_colors = interface
            .as_ref()
            .and_then(mandrake_tag::InterfaceColorTable::from_collection);
    }
    let global_tint = sprites
        .set
        .scenery_objects
        .media
        .as_ref()
        .map_or_else(Default::default, |m| m.global_tint);
    // The models take the map's tint too (the client's attach_model_media); a model with a core
    // tint of its own is rare and takes the map's here.
    let map_shade = m2soft::shade::of_tint(mandrake_view::media::slot0_tint(
        global_tint.fraction,
        global_tint.color,
    ));
    println!("map tint: {map_shade:06x}");
    if let Some(scene) = model_scene.as_mut() {
        scene.set_shade(map_shade);
    }
    // The drops' images for the CPU's rain (`--rain-draw cpu`), fogged by their own depth.
    // Unshaded: the client's drops (`--fog engine`, `--lighting off`) stay light on cr01; with the
    // particles' own shade (a quarter of the brightness) they all but vanish here.
    let rain_art = (!o.rain_maggie)
        .then_some(sprites.particle_sprites.as_ref())
        .flatten()
        .map(|p| {
            m2soft::rain::RainArt::new(
                p.bitmap_count(),
                |i| {
                    let f = builder.frame_refs.get(p.atlas_index(i)?)?;
                    let (w, h) = builder.image_size(f.image_index);
                    Some((w, h, builder.image_texels(f.image_index)))
                },
                m2soft::rain::UNSHADED,
            )
        })
        .filter(|a| !a.is_empty())
        .map(|mut a| {
            if let Some(f) = &fog {
                a.set_fog(f, mandrake_view::model_surfaces::WORLD_ONE);
            }
            a
        });
    let mut streaks = Vec::new();
    let (mut rain_drops, mut rain_pixels, mut rain_cycles) = (0u64, 0u64, 0u64);
    drop(builder);
    let tex = game
        .tag(*b".256", game.mesh.landscape_tag)
        .ok_or("the landscape texture is missing")?;
    let t0 = Instant::now();
    // The scenery's shadows are painted into the landscape, as the client's landscape texels.
    let shadows = if o.scenery {
        scenery_shadows(&game, &sprites)
    } else {
        Vec::new()
    };
    let overlays: Vec<_> = shadows.iter().map(ObjectShadow::overlay).collect();
    println!("scenery shadows: {}", shadows.len());
    let mut land =
        Landscape::from_tags_with_shade(&game.mesh_data, &game.mesh, &tex, &overlays, |g, w| {
            models::Animated::ground(&mut animated_models, g, w);
        })?;
    let (cols, rows) = (game.mesh.cell_width.into(), game.mesh.cell_height.into());
    // The grid points under water.
    let submerged: Vec<bool> = {
        let mesh_flags = game
            .mesh_data
            .get(0x4c..0x50)
            .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
        (0..=usize::from(game.mesh.cell_height))
            .flat_map(|row| (0..=usize::from(game.mesh.cell_width)).map(move |col| (col, row)))
            .map(|(col, row)| {
                game.mesh.cell_at(col, row).is_some_and(|c| {
                    mandrake_view::media::is_media_vertex(c.flags, c.model_index, mesh_flags)
                })
            })
            .collect()
    };
    let mut fast = match o.lod {
        Some(error) => {
            let texture_cells = m2soft::maggie::cells_per_tile(&land, cols);
            let simple = m2soft::fast::Simple {
                texture_cells,
                error,
                submerged: &submerged,
                cache: cache.as_deref(),
            };
            FastLandscape::simplified(&land, cols, rows, &simple)
        }
        None => FastLandscape::new(&land, cols, rows),
    };
    let t_land = t0.elapsed().as_millis();
    trace("landscape built");
    let t1 = Instant::now();
    // The fog's added colour makes up for the rounding too.
    let fogged = !o.fog_off && game.mesh.landscape_shading.fog.density() > 0.0;
    let lift = if fogged { [0; 3] } else { m2soft::maggie::LIFT };
    let mut mag_land =
        MaggieLandscape::with_cache(&land, cols, rows, fast.tris(), lift, cache.as_deref());
    mag_land.mip = o.mip;
    // The marks a battle leaves on the ground (`--marks`).
    let mut ground = land.bare.take().filter(|_| o.marks).map(|b| {
        ground::Ground::new(
            b.texels,
            overlays,
            (land.tex_w, land.tex_h),
            cache.as_deref(),
        )
    });
    if let Some(g) = ground.as_mut() {
        for edit in &old_marks {
            g.apply(edit, &sprites);
        }
        g.encode(&mut mag_land, u32::MAX, &|_| true);
        println!("ground marks: ready in {} ms", g.ready_ms);
    }
    drop(old_marks);
    let t_tiles = t1.elapsed().as_millis();
    trace("Maggie tiles ready");
    let mut team_store: Option<SpriteSource> = None;
    let mut animator = UnitAnimator::with_engine_idle(EngineIdleModel::new(&game.sim));
    animator.never_glide();
    animator.seed_motions(unit_motions(&game.sim, None));
    trace("animator ready");
    let (w, h) = o.size;
    let mut bars = if o.hud {
        let plugins: Vec<&str> = game.plugins.iter().map(String::as_str).collect();
        let t = Instant::now();
        let hud = mandrake_hud::hud::load_for_game(
            Path::new(&o.data),
            &plugins,
            None,
            None,
            Some(&game.mesh_data),
            &game.mesh,
            None,
            &game.sim,
            // The units' names come from the sim's random state before the map load.
            Some(game.rng_at_start),
            (w, h),
            // As the client's defaults: the control bar in a game (Shift+F6 toggles it), none
            // and locked for a film. The status bar is shown.
            (live, !live, true),
        );
        println!(
            "bars {} ms{}",
            t.elapsed().as_millis(),
            if hud.is_some() { "" } else { ": not loaded" }
        );
        hud.map(bars::Bars::new)
    } else {
        None
    };
    trace("bars ready");
    let names = mandrake_session::films::read_header(&film)
        .map(mandrake_session::films::player_names)
        .unwrap_or_default();
    let mut overlays = overlay::Overlays::default();
    let mut clicks = clicks::Clicks::default();
    let mut hints_shown: Option<bool> = None;
    let mut map = if o.hud {
        let t = Instant::now();
        let plugins: Vec<&str> = game.plugins.iter().map(String::as_str).collect();
        let mesh_flags = game
            .mesh_data
            .get(0x4c..0x50)
            .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
        let mm = mandrake_sprites::drawn_world::minimap_start(&game.sim).and_then(|start| {
            mandrake_hud::minimap::Minimap::load_with_options(
                Path::new(&o.data),
                &plugins,
                None,
                None,
                &game.mesh,
                mesh_flags,
                &start,
                (w as i32, h as i32),
            )
        });
        println!(
            "overhead map {} ms{}",
            t.elapsed().as_millis(),
            if mm.is_some() { "" } else { ": not loaded" }
        );
        mm.map(|mut mm| {
            if mesh_flags & mandrake_hud::hud::MESH_FLAG_MAP_HIDDEN_AT_START == 0 {
                mm.set_visible(true, 1);
            }
            map::Map::new(mm)
        })
    } else {
        None
    };
    let world_frame =
        mandrake_view::model_surfaces::WorldFrame::new(game.mesh.cell_width, game.mesh.cell_height);
    let mut map_time = Duration::ZERO;
    let mut map_worst = Duration::ZERO;
    // The slowest frame after the first 30, and the frames over 50 ms (a visible hitch).
    let (mut frame_worst, mut slow_frames) = (Duration::ZERO, 0u32);
    let mut frame_start = Instant::now();
    let mut at_start = [Duration::ZERO; 4];
    let mut ticks_at_start = 0u32;
    println!(
        "sprites {} ms (decoding {t_decode} ms): {}",
        t2.elapsed().as_millis(),
        store.describe()
    );
    // Team 0 is the recording player's, as the client's LOCAL_PLAYER_TEAM; in a network game,
    // the local player's.
    let team = o.team.unwrap_or_else(|| match net {
        Some(_) => u8::try_from(game.sim.engine.local_team()).unwrap_or(0),
        None => 0,
    });
    println!(
        "setup {} ms, landscape {t_land} ms, Maggie tiles {t_tiles} ms; {} units, following team {team}",
        game.setup_ms,
        game.sim.units.len()
    );

    // Declared before the screen, so they are dropped after it closes.
    let mut bufs = [0; 3].map(|_| Frame16::new(w, h));
    // The world is drawn between the bars, as the client's view region.
    let (mut view_top, mut view_h) = bars.as_ref().map_or((0, h), |b| b.view_rows(h));
    for b in &mut bufs {
        b.set_view(view_top, view_h);
    }
    let mut back = 0;
    let (mut land_pixels, mut land_tris) = (0u64, 0u64);
    // CPU cycles (68k only): tiles, sort, triangles, and the frame clear.
    let mut land_cycles = [0u64; 4];
    // Triangles sorted, and cycles rasterising the fog's depths.
    let (mut land_sorted, mut land_fog) = (0u64, 0u64);
    let mut land_fog_clip = [0u64; 2];
    let mut fog_cycles = 0u64;
    let mut fog_pass = fog.as_ref().map(|_| {
        let mut p = m2soft::fog::FogPass::new(w, h);
        p.set_cell8(o.fog_cell8);
        p.set_keep(o.fog_keep);
        p
    });
    // --cover-check: frames with undrawn pixels, their total and the most in one frame.
    let mut uncovered = (0u32, 0u64, 0usize);
    // Frames whose clear was skipped (`covers_view`), and of those (--cover-check) how many had
    // undrawn pixels.
    let mut covered_frames = 0u32;
    // The ground and the models, kept while the camera stands (with fog, its map is kept too:
    // `FogPass::set_keep`).
    let mut still = (o.still && (fog.is_none() || o.fog_keep) && !o.cover_check)
        .then(m2soft::still::StillView::default);
    // When new marks were last drawn, and whether any are in the tiles since.
    let mut marks_at = Instant::now();
    let mut marks_new = false;
    // The tick the water in view last moved, if any was.
    let mut water_at: Option<u32> = None;
    // Statistics: frames in which marks, water and models changed the view.
    let mut change_count = [0u32; 3];
    let mut covered_but_undrawn = 0u32;
    let mut scratch = Scratch::default();
    let mut follow = Follow { team, target: None };
    let mut cam = Camera::from_myth_observer([0.0; 3], 0.0, 0.0, 0.0);
    cam.distance = 24.0;
    cam.yaw = 2.2;
    cam.pitch = 0.75;
    let mut aspect = w as f32 / view_h as f32;
    // The player's camera: the film's follow camera until a key or the screen edge moves it, then
    // the client's observer, stepped 30 times a second and drawn between its last two steps.
    let mut inp = input::Input::new();
    let mut play = live.then(|| play::Play::new(&inp.controls));
    // The selection the status bar shows (None: tell it again).
    let mut hud_selection: Option<Vec<u32>> = None;
    // The status bar's art for each of the player's unit types, loaded now: the first selection
    // of a type would otherwise stop the game for over a second on the V4 (its portraits).
    if let (Some(_), Some(b)) = (play.as_ref(), bars.as_mut()) {
        let t = Instant::now();
        let world = &game.sim.engine;
        let mut types = Vec::new();
        for m in &world.monsters {
            if let Some(id) = m.unit_key()
                && !types.contains(&m.definition)
                && mandrake_hud::selection_rules::band_eligible(world, id)
            {
                types.push(m.definition);
                b.hud.set_selection(world, &[id]);
            }
        }
        b.hud.set_selection(world, &[]);
        println!(
            "status art for {} unit types: {} ms",
            types.len(),
            t.elapsed().as_millis()
        );
    }
    let mut demo_clicks = if o.play_demo {
        input::demo_clicks(w as i16, h as i16)
    } else {
        Vec::new()
    };
    for &(t, code, hold) in &o.keys_at {
        let key = |kind, t| {
            let e = input::Event {
                kind,
                code,
                x: 0,
                y: 0,
            };
            (t, e)
        };
        demo_clicks.push(key(input::KEY_DOWN, t));
        demo_clicks.push(key(input::KEY_UP, t + hold));
    }
    for &(t, x, y, code) in &o.clicks_at {
        for (dt, kind) in [
            (0.0, input::MOVED),
            (0.02, input::BUTTON_DOWN),
            (0.1, input::BUTTON_UP),
        ] {
            demo_clicks.push((t + dt, input::Event { kind, code, x, y }));
        }
    }
    for &(t, n) in &o.wheel_at {
        let e = input::Event {
            kind: input::WHEEL,
            code: n as u8,
            x: 0,
            y: 0,
        };
        demo_clicks.push((t, e));
    }
    demo_clicks.sort_by(|a, b| a.0.total_cmp(&b.0));
    demo_clicks.reverse();
    let mut cam_control = mandrake_hud::camera_control::CameraControl::new_for_map(0, false);
    cam_control.set_mesh_limits(
        &game.mesh_data,
        (game.mesh.cell_width, game.mesh.cell_height),
    );
    // The game's observer, at its start height and pitch, facing as the camera did; it is aimed
    // at the followed units until the player moves it.
    let mut observer = mandrake_view::camera::ObserverController::from_camera(&cam);
    cam_control.seed(
        mandrake_hud::camera_control::ObserverState {
            x: 0.0,
            y: 0.0,
            z: mandrake_hud::camera_control::START_HEIGHT,
            facing: (cam.yaw - core::f32::consts::FRAC_PI_2).rem_euclid(core::f32::consts::TAU),
            pitch: mandrake_hud::camera_control::START_PITCH,
            zoom: 0.0,
        },
        &mut observer,
        world_frame,
    );
    let mut user_camera = false;
    // A restored game starts where its observer was saved (the client's `set_saved_observer`).
    let start_at = game
        .sim
        .save_loaded_observer
        .take()
        .map(|saved| {
            (
                (saved.x, saved.y),
                saved.facing as u16,
                saved.zoom as f32 / 65536.0,
            )
        })
        .or_else(|| {
            let now = cam_control.observer(&observer, world_frame);
            o.look.map(|point| (point, now.location().facing, now.zoom))
        });
    if let Some((point, facing, zoom)) = start_at {
        let location = mandrake_hud::camera_control::ObserverLocation { point, facing };
        cam_control.set_actual_observer_location_and_zoom(
            location,
            zoom,
            game.sim.current_tick as i32,
            &mut observer,
            world_frame,
        );
        observer.apply_to(&mut cam, |x, z| {
            game.mesh.terrain_height_at(
                f32::from(game.mesh.cell_width) * 0.5 - x,
                z + f32::from(game.mesh.cell_height) * 0.5,
            )
        });
        user_camera = true;
    }
    // The map's weather (rain, snow): the client's particle field, fed the observer's point.
    let mut particle_field = weather
        .then(|| {
            mandrake_sprites::effects::load_particle_field(
                &game.small,
                Some(&game.large),
                &game.mesh,
                &game.sim,
                cam_control
                    .observer(&observer, world_frame)
                    .location()
                    .point,
            )
        })
        .flatten();
    let mut map_end = play.is_some().then(|| {
        mandrake_hud::carnage_report::MapEnd::new(
            mandrake_hud::carnage_report::has_alternative_next_level(&game.mesh_data),
        )
    });
    let mut prev_cam = cam.current_state();
    let mut cam_played = Duration::ZERO;
    let (half_w, half_d) = (
        f32::from(game.mesh.cell_width) * 0.5,
        f32::from(game.mesh.cell_height) * 0.5,
    );

    trace("frame buffers allocated; opening the screen");
    let mut screen = Screen::open(&bufs[2])?;
    // Replays too: the pointer at a screen edge scrolls the camera there as well.
    screen.show_pointer();
    let mut last_view = cam.clone();
    // Dropped before every buffer Maggie draws into (all declared above): their pending span
    // tails go to the never-freed sink, not into freed memory.
    let _maggie_tails = MaggieTails;
    trace("screen open");
    let mut sound = o.sound.then(|| {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.subsec_nanos());
        sound::Sound::load(Path::new(&o.data), &game, &cam, seed)
    });
    trace("sounds loaded");
    let mut sound_time = Duration::ZERO;
    if let Some(b) = bars.as_mut() {
        let t = Instant::now();
        overlays.prepare_keys(&mut b.hud, &inp.controls);
        println!("key table {} ms", t.elapsed().as_millis());
    }
    let start = Instant::now();
    let (mut frames, mut late_ticks) = (0u32, 0u32);
    let (mut sim_time, mut draw_time, mut show_time) =
        (Duration::ZERO, Duration::ZERO, Duration::ZERO);
    let mut window = (Instant::now(), 0u32);
    let mut billboards = Vec::new();
    let mut ground_overlays: Vec<ObjectShadow> = Vec::new();
    let glow_light = {
        let c = game.mesh.landscape_shading.light_color;
        m2soft::glow::GlowLight::new(c.map(|v| (v >> 8) as u8), GLOW_SHARE, GLOW_FULL)
    };
    // Shadows: a shade level less moves sunlit ground dark_weight/256 of the way to the dark
    // colour over the transition level's span (`LandscapeShadingTable::build`).
    let shadow_light = {
        let sh = &game.mesh.landscape_shading;
        let m = sh.transition_level(256).max(1) as f32;
        m2soft::glow::GlowLight::darken(
            sh.dark_color.map(|v| (v >> 8) as u8),
            f32::from(sh.dark_weight.max(0)) / 256.0 / m,
        )
    };
    let mut glow_mask = None::<m2soft::glow::GlowMask>;
    let mut shadow_mask = None::<m2soft::glow::GlowMask>;
    let (mut glow_count, mut glow_laid, mut glow_pixels) = (0u64, 0u64, 0u64);
    let mut glow_cycles = [0u64; 3];
    // The rain's screen_streaks: cycles, and particles alive.
    let mut streak_stats = [0u64; 2];
    let mut near_rain = mandrake_sprites::particles::NearRain::new(0x5eed_4a1e);
    // The billboards' parts: units (and markers), static scenery, dynamic scenery.
    let mut bb_parts = [0u64; 3];
    // Cycles spent on glows found off screen, and on those laid.
    let mut glow_each = [0u64; 2];
    // The map's scenery, as the client's `refresh_static_scenery`: the static billboards made once
    // (and again when the scenery changes), the animated ones each frame.
    let mut scenery_animator = SceneryAnimator::new(
        &game.mesh,
        &sprites.scenery_objects,
        &sprites.scenery_visuals,
    );
    let mut scenery = if o.scenery {
        static_scenery(&game, &sprites, &scenery_animator)
    } else {
        Vec::new()
    };
    let mut scenery_blocks = SceneryBlocks::new(&scenery);
    let mut block_state = Vec::new();
    let mut world = mandrake_sprites::world_view::WorldView::default();
    let (mut pass_scratch, mut order) = (SpritePassScratch::default(), SpritePassOrder::default());
    let iface = InterfaceView::default();
    let mut sprite_time = Duration::ZERO;
    let mut bar_time = Duration::ZERO;
    // Where the per-tick and per-frame sprite work goes: [step, observe, tick_units] a tick,
    // [drawn_world, billboards, sort, draw] a frame.
    let (mut tick_parts, mut frame_parts) = ([Duration::ZERO; 3], [Duration::ZERO; 5]);
    let (mut model_tris, mut model_spans) = (0u64, 0u64);
    let (mut model_float_tris, mut model_float_spans) = (0u64, 0u64);
    let mut model_cycles = [0u64; 3];
    let lap = |t: &mut Instant, acc: &mut Duration| {
        let now = Instant::now();
        *acc += now - *t;
        *t = now;
    };
    let mut sprite_count = 0u64;
    let mut blended_count = 0u64;
    let mut reflection_count = 0u64;
    let mut model_reflection_tris = 0u64;
    // The map's water (`--water`), for the reflections (where its plane is over land) and the
    // surface's wobble.
    let water_media = if o.water {
        sprites.set.scenery_objects.media.clone()
    } else {
        None
    };
    // And its surface's wobble.
    let mut wobble = water_media
        .as_deref()
        .and_then(|m| wobble::Wobble::new(&game.mesh, m, &mut fast));
    if let Some(w) = &wobble {
        println!("water wobble: {} points; {}", w.len(), w.pace());
    }
    // The models over reflective water, and the water's height under each (the client's
    // claim_model_cells: any reflective cell under the model's bounds), with the reflections'
    // tint.
    let mirrored: Vec<(usize, f32)> = match (&model_scene, water_media.as_deref()) {
        (Some(scene), Some(m)) => (0..scene.instance_count())
            .filter_map(|i| {
                let (c, r) = scene.instance_bounds(i)?;
                let cell =
                    |x: f32, z: f32| (((half_w - x) * 512.0) as i32, ((z + half_d) * 512.0) as i32);
                let (x0, y0) = cell(c[0] + r, c[2] - r);
                let (x1, y1) = cell(c[0] - r, c[2] + r);
                // The highest water under it (a ship's own cells can hold the water's floor).
                let mut h: Option<i16> = None;
                for y in (y0 >> 9)..=(y1 >> 9) {
                    for x in (x0 >> 9)..=(x1 >> 9) {
                        if let Some(s) = m.reflective_surface(x << 9, y << 9) {
                            h = Some(h.map_or(s, |h| h.max(s)));
                        }
                    }
                }
                h.map(|h| (i, f32::from(h) / 512.0))
            })
            .collect(),
        _ => Vec::new(),
    };
    let mirror_shade = water_media.as_deref().map_or(m2soft::shade::WHITE, |m| {
        m2soft::shade::of_tint(m.reflection_tint(mandrake_sprites::media::CoreRef {
            global: true,
            ..Default::default()
        }))
    });
    let ground_models = model_scene.as_ref().is_some_and(|m| m.has_ground());
    if ground_models {
        println!("models with surfaces in the ground: drawn with the landscape");
    }
    if !mirrored.is_empty() {
        println!(
            "model reflections: {} models, tint {mirror_shade:06x}",
            mirrored.len()
        );
        // The reflections go between the landscape's water and its dry land.
        if water_media.is_some() {
            fast.set_water(&submerged);
        }
    }
    let mut wobble_time = Duration::ZERO;
    let mut billboard_count = 0u64;
    let mut unit_shadows = UnitShadowCache::default();
    unit_shadows.keep_resting_sprites = true;
    let mut ended = false;
    let cull = o.cull;
    let mut played = Duration::ZERO;
    // The game's speed (the speed keys), as the client's: the sim's clock runs at speed/256 of
    // the real one. Films and maps that lock the keys keep normal speed.
    let mut speed = mandrake_sim::game_speed::GameSpeed::for_map(
        if live {
            mandrake_sim::game_speed::GameMode::Solo
        } else {
            mandrake_sim::game_speed::GameMode::Film
        },
        game.mesh.mesh_id,
        &game.mesh_data,
        mandrake_sim::game_speed::NORMAL_INDEX,
    );
    let (mut sim_clock, mut last_real) = (Duration::ZERO, Duration::ZERO);
    // `--shots`: the ticks still to come, and the time as the game sees it.
    let mut shots = o.shots.iter().copied().peekable();
    let mut shot_clock = Duration::ZERO;
    let mut scores_toggled = false;
    // A network game whose host went away: since when, and the line that says so.
    let mut host_gone: Option<(Instant, Vec<u8>)> = None;
    let mut level_end = None;
    let (mut paused, mut dropped) = (false, false);
    let mut dialog_input = Vec::new();
    let mut in_game = menus.as_ref().map(|m| m.in_game());
    let (mut pause_demo_done, mut pause_click_done) = (false, false);
    // A snapshot the save prompt asked for, a save to make (both from the next frame drawn), and
    // whether `--save-at` has saved.
    let (mut want_snapshot, mut pending_save, mut save_test_done) = (false, None::<Vec<u8>>, false);
    let mut pending_save_line: Option<&'static str> = None;
    let mut next_return = 2.0f32;
    let mut overlay_before = false;
    let mut won = false;
    // Loaded only now, with everything set up: the host starts the game when everyone has said
    // so, and from then on expects answers to its pings, which nothing gives during the set-up
    // (minutes on the V4 for a map whose sprite pages aren't cached). Said straight after the
    // game data, a V4 that had already read the host's barrier answered it, and the host dropped
    // it a few seconds into its sprite pages.
    if let Some(n) = net.as_mut() {
        n.map_loaded();
        println!(
            "net: the map is loaded; local player {} (game player {})",
            n.local_id,
            game.sim.local_player()
        );
    }
    // A new level, or its saved game after a loss.
    let mut hands = match o.bot && (o.play.is_some() || o.restore.is_some()) {
        true => {
            let level = game.mesh.mesh_id.to_string();
            let plan = m2bot::plan::parse(m2bot::plan::of(level.trim()))?;
            let seed = game.sim.sync_snapshot.0;
            Some(hands::Hands::new(m2bot::player::Player::new(seed, plan)))
        }
        false => None,
    };
    loop {
        // `--win-after`: what a map's end-game action does for the player's victory (winner, a
        // 10-second end, then the victory code), so the campaign flow can be tested unattended.
        if play.is_some()
            && !won
            && o.win_after
                .is_some_and(|s| start.elapsed().as_secs_f32() >= s)
        {
            won = true;
            let tick = game.sim.current_tick as i32;
            let w = &mut game.sim.engine;
            w.game.winner = 0;
            if let Err(e) = w.game.end_game(0, tick, &mut w.game_options) {
                println!("--win-after: {e:?}");
            }
            w.game.end_code = 1;
            println!("--win-after: the level is won at tick {tick}");
        }
        // A level that reached its end: the fade to black over the engine's last ticks and the
        // black's short hold (the client's `MapEnd`), then its report and back to the menus.
        let end_now = start.elapsed().as_secs_f64();
        if let Some(end) = map_end.as_mut() {
            end.update(
                mandrake_hud::carnage_report::EndStage::of(&game.sim),
                end_now,
            );
        }
        // A network game ends for us once its end barrier has run (or been given up on).
        if map_end.as_ref().is_some_and(|end| end.finished(end_now))
            && net.as_ref().is_none_or(|n| n.ended() || n.end_given_up())
        {
            let map = bars
                .as_ref()
                .and_then(|b| b.hud.map_name(game.mesh.string_list_tag))
                .unwrap_or_else(|| o.play.clone().unwrap_or_default());
            let alternative =
                mandrake_hud::carnage_report::has_alternative_next_level(&game.mesh_data);
            level_end = Some(finish_level(
                Path::new(&o.data),
                &game.sim,
                &map,
                alternative,
                &report_names,
            ));
            println!("level over at tick {}", game.sim.current_tick);
            break;
        }
        let mut input = screen.poll();
        let overlay = menus.as_ref().is_some_and(|m| m.overlay_open());
        dialog_input.clear();
        // Key presses wait for the next tick's `Play::tick` (a frame may run none).
        if play.is_none() {
            inp.clear_actions();
        }
        {
            let real = match shots.peek() {
                Some(&t) => {
                    let due = t.saturating_sub(game.sim.current_tick);
                    shot_clock += TICK * due.clamp(1, MAX_CATCH_UP);
                    shot_clock
                }
                None if o.fast => {
                    shot_clock += TICK;
                    shot_clock
                }
                None => start.elapsed(),
            };
            sim_clock += (real - last_real) * speed.speed().max(0) as u32 / 256;
            last_real = real;
        }
        let orders = clicks::Orders {
            targeting: play
                .as_ref()
                .is_some_and(|p| p.targeting(bars.as_ref().map(|b| &b.hud))),
            right_through_ui: inp.controls.options.right_click_through_ui,
        };
        while let Some(e) = screen.event() {
            if overlay {
                dialog_input.push(e);
            } else if !clicks.route(
                &e,
                bars.as_mut().map(|b| &mut b.hud),
                map.as_mut(),
                &inp.keys,
                inp.buttons,
                orders,
            ) && !play.as_mut().is_some_and(|p| {
                let hud = bars.as_mut().map(|b| &mut b.hud);
                p.chat_event(e, &inp, &mut game.sim, hud)
            }) {
                inp.handle(e);
            }
        }
        // `--bot`: its clicks and keys, as if they came from the screen.
        if let (Some(b), Some(p)) = (hands.as_mut(), play.as_mut())
            && !overlay
            && !paused
            && !ended
        {
            let (frame, targeting) = bars.as_ref().map_or_else(
                || (mandrake_tag::Rect::new(0, 0, h as i32, w as i32), false),
                |b| (b.hud.view_frame(), p.targeting(Some(&b.hud))),
            );
            let made = b.act(&hands::Eyes {
                sim: &game.sim,
                scene: play::Scene {
                    mesh: &game.mesh,
                    camera: &last_view,
                    window: (view_top, w, view_h),
                    sprites: &sprites,
                    animator: &animator,
                },
                selected: &p.selected,
                targeting,
                frame,
                map: map.as_ref().map(|m| &m.mm.map),
                controls: &inp.controls,
            });
            let t = start.elapsed().as_secs_f32();
            demo_clicks.extend(made.into_iter().rev().map(|e| (t, e)));
        }
        // The scripted events (`--play-demo`, `--key-at`, `--click-at`, `--wheel-at`), as if
        // they came from the screen.
        while demo_clicks
            .last()
            .is_some_and(|(t, _)| *t <= start.elapsed().as_secs_f32())
        {
            if let Some((_, e)) = demo_clicks.pop()
                && !clicks.route(
                    &e,
                    bars.as_mut().map(|b| &mut b.hud),
                    map.as_mut(),
                    &inp.keys,
                    inp.buttons,
                    orders,
                )
                && !play.as_mut().is_some_and(|p| {
                    let hud = bars.as_mut().map(|b| &mut b.hud);
                    p.chat_event(e, &inp, &mut game.sim, hud)
                })
            {
                inp.handle(e);
            }
        }
        let mut bar_pause = false;
        let mut bar_hints = false;
        // The interface's keys (the client's `dispatch_press`, the parts outside the selection).
        {
            use mandrake_conf::controls::ControlAction as A;
            let mut map_button = false;
            for (a, shift) in inp.take_matching(&[
                A::OverheadMap,
                A::PauseGame,
                A::ToggleScores,
                A::ToggleControlBar,
                A::ToggleStatusBar,
                A::ToggleFpsDisplay,
                A::Quit,
                A::GameSpeedUp,
                A::GameSpeedDown,
                A::Screenshot,
                A::ZoomIn,
                A::ZoomOut,
            ]) {
                match a {
                    A::OverheadMap => map_button = true,
                    A::PauseGame if menus.is_some() => bar_pause = true,
                    A::PauseGame => {
                        paused = !paused;
                        println!("game {}", if paused { "paused" } else { "resumed" });
                    }
                    A::ToggleScores => scores_toggled = !scores_toggled,
                    A::ToggleControlBar | A::ToggleStatusBar => {
                        let status = a == A::ToggleStatusBar;
                        if let Some(b) = bars.as_mut()
                            && let Some(shown) = if status {
                                Some(b.hud.toggle_status_bar())
                            } else {
                                b.hud.toggle_control_bar()
                            }
                        {
                            // The world's window grows or shrinks with it, as the client's
                            // view bars.
                            (view_top, view_h) = b.view_rows(h);
                            aspect = w as f32 / view_h as f32;
                            for (i, f) in bufs.iter_mut().enumerate() {
                                f.set_view(view_top, view_h);
                                b.forget(i);
                            }
                            println!(
                                "{} bar {}",
                                if status { "status" } else { "control" },
                                if shown { "shown" } else { "hidden" }
                            );
                        }
                    }
                    A::ToggleFpsDisplay => {
                        if let Some(b) = bars.as_mut() {
                            b.hud.fps.toggle();
                        }
                    }
                    A::Quit => input |= 1,
                    // A network game runs at the host's speed.
                    A::GameSpeedUp | A::GameSpeedDown if net.is_some() => {}
                    A::GameSpeedUp | A::GameSpeedDown => {
                        if let Some(index) = speed.adjust(a == A::GameSpeedUp, shift) {
                            println!("game speed {}/256 (index {index})", speed.speed());
                            if let Some(b) = bars.as_mut() {
                                b.hud.show_speed_popup(index, popup_now(start));
                            }
                        }
                    }
                    A::Screenshot => input |= 2,
                    A::ZoomIn | A::ZoomOut if shift => {
                        inp.zoom_presets.push(a == A::ZoomIn);
                    }
                    _ => {}
                }
            }
            if map_button
                && let Some(ev) = bars.as_mut().and_then(|b| {
                    b.hud.push(
                        mandrake_hud::hud::BarId::Status,
                        mandrake_tag::hud::status_item::OVERHEAD_MAP,
                    )
                })
            {
                clicks.events.push(ev);
            }
        }
        for ev in std::mem::take(&mut clicks.events) {
            println!("bar button: {ev:?}");
            let shift = inp.keys.modifiers().shift;
            let hud = bars.as_mut().map(|b| &mut b.hud);
            match ev {
                mandrake_hud::hud::HudEvent::Pause => bar_pause = true,
                mandrake_hud::hud::HudEvent::Help { open } => bar_hints = open,
                mandrake_hud::hud::HudEvent::OverheadMap { shown } => {
                    if let Some(m) = map.as_mut() {
                        m.mm.set_visible(
                            shown,
                            mandrake_sprites::media::local_time(game.sim.current_tick),
                        );
                    }
                }
                mandrake_hud::hud::HudEvent::Command { kind } => {
                    if let Some(p) = play.as_mut() {
                        p.bar_click(kind, shift, &mut game.sim, hud);
                    }
                }
                mandrake_hud::hud::HudEvent::Inventory { slot } => {
                    if let Some(p) = play.as_mut() {
                        p.inventory_select_slot(slot, shift, false, &mut game.sim, hud);
                    }
                }
            }
        }
        if let (Some(m), Some(in_game)) = (menus.as_deref_mut(), in_game.as_mut()) {
            let t = start.elapsed().as_secs_f32();
            let pause_now = input & 4 != 0
                || bar_pause
                || o.pause_at.is_some_and(|p| t >= p && !pause_demo_done);
            if o.pause_at.is_some_and(|p| t >= p) {
                pause_demo_done = true;
            }
            if let Some(((x, y), at)) = o.pause_click.zip(o.pause_at).filter(|_| overlay)
                && t >= at + 2.0
                && !pause_click_done
            {
                pause_click_done = true;
                for kind in [input::MOVED, input::BUTTON_DOWN, input::BUTTON_UP] {
                    dialog_input.push(input::Event {
                        kind,
                        code: 0,
                        x,
                        y,
                    });
                }
            }
            // `--menu-demo`: the mission objectives (and any other dialog) get Return every two
            // seconds, until `--pause-at` when it is given.
            // A dialog that has just opened is given its two seconds too.
            if overlay && !overlay_before {
                next_return = next_return.max(t + 2.0);
            }
            overlay_before = overlay;
            if overlay && o.menu_demo && o.pause_at.is_none_or(|p| t < p) && t >= next_return {
                next_return = t + 2.0;
                for kind in [input::KEY_DOWN, input::KEY_UP] {
                    dialog_input.push(input::Event {
                        kind,
                        code: 0x44,
                        x: 0,
                        y: 0,
                    });
                }
            }
            let ask = if overlay {
                m.overlay_frame(in_game, &dialog_input)
            } else if pause_now {
                m.open_pause()
            } else if bar_hints {
                let advances = (game.sim.engine.map_actions.as_ref())
                    .map_or(0, |actions| actions.mission_advances);
                m.open_hints(advances)
            } else if inp.take_action(mandrake_conf::controls::ControlAction::Quicksave)
                || o.save_at.is_some_and(|s| t >= s) && !save_test_done
            {
                save_test_done |= o.save_at.is_some_and(|s| t >= s);
                m.quicksave()
            } else {
                m.idle()
            };
            want_snapshot |= ask.snapshot;
            if ask.save.is_some() {
                pending_save = ask.save.clone();
                pending_save_line = ask.save_line;
            }
            // A network game runs on under the dialogs (its pause is the host's, not done yet).
            if let Some(p) = ask.paused.filter(|_| net.is_none()) {
                paused = p;
                println!("game {}", if p { "paused" } else { "resumed" });
            }
            if ask.dropped {
                println!("level left at tick {}", game.sim.current_tick);
                dropped = true;
                break;
            }
        }
        // The Help button shows whether the hints are open (the client's `set_hints_open`).
        if let (Some(m), Some(b)) = (menus.as_deref(), bars.as_mut()) {
            let open = m.hints_open();
            if hints_shown != Some(open) {
                hints_shown = Some(open);
                let item = mandrake_tag::hud::status_item::HELP;
                let hud = &mut b.hud;
                if hud
                    .button(mandrake_hud::hud::BarId::Status, item)
                    .is_some_and(|b| (b.state == 1) != open)
                {
                    let _ = hud.push(mandrake_hud::hud::BarId::Status, item);
                }
            }
        }
        if paused {
            // No ticks while a dialog holds the game; the clock restarts from here on resuming.
            played = sim_clock;
        }
        let quit_keys = if menus.is_some() { 1 } else { 5 };
        if input & quit_keys != 0
            || o.seconds
                .is_some_and(|s| start.elapsed().as_secs_f32() >= s)
        {
            break;
        }
        // The sim: the ticks that are due, up to MAX_CATCH_UP; past that, the film slows down.
        // Only one a frame while less than two ticks behind: a slow frame (the sim's map actions
        // every 32 ticks) is caught up over the next few frames, which draw faster than 30 a
        // second, instead of in one frame that runs two ticks.
        let ts = Instant::now();
        let mut stepped = 0;
        // A network game: the stamped commands in, then the ticks its pace allows this frame.
        let mut net_frame = None;
        if let Some(n) = net.as_mut() {
            if n.poll(&mut game.sim).host_lost && !n.ended() && host_gone.is_none() {
                println!("net: the host is gone at tick {}", game.sim.current_tick);
                let line = bars
                    .as_ref()
                    .map(|b| net_line(&b.hud, net_lines::STRING_HOST_LOST, b""))
                    .unwrap_or_default();
                println!("console: {}", String::from_utf8_lossy(&line));
                host_gone = Some((Instant::now(), line));
            }
            if host_gone
                .as_ref()
                .is_some_and(|(at, _)| at.elapsed() >= HOST_GONE_HOLD)
            {
                break;
            }
            net_frame = Some(n.frame(&mut game.sim));
        }
        let limit = if played + 2 * TICK < sim_clock {
            MAX_CATCH_UP
        } else {
            1
        };
        while !ended
            && match net_frame.as_mut() {
                Some(f) => f.next_body(&mut net::SimNet(&mut game.sim)),
                None => played + TICK <= sim_clock,
            }
        {
            if net_frame.is_none() && stepped == limit {
                if limit < MAX_CATCH_UP {
                    break;
                }
                late_ticks += 1;
                played = sim_clock;
                break;
            }
            if (net.is_none() && game.sim.ticks_stopped()) || game.sim.engine_stop.is_some() {
                ended = true;
                println!("film ended at tick {}", game.sim.current_tick);
                break;
            }
            let mut t = Instant::now();
            let tick_parts_before = tick_parts;
            if let Some(p) = play.as_mut() {
                p.polls = popup_now(start);
                let scene = play::Scene {
                    mesh: &game.mesh,
                    camera: &last_view,
                    window: (view_top, w, view_h),
                    sprites: &sprites,
                    animator: &animator,
                };
                p.tick(
                    &mut inp,
                    &mut game.sim,
                    &scene,
                    bars.as_mut().map(|b| &mut b.hud),
                    clicks.order_at.take(),
                );
                if let Some(s) = sound.as_mut() {
                    for (units, kind) in p.voices.drain(..) {
                        s.voices(&game.sim, &units, kind, &last_view);
                    }
                }
                p.voices.clear();
            }
            if let Some(actions) = game.sim.engine.map_actions.as_mut() {
                actions.overhead_map_state =
                    map.as_ref().map_or(0, |m| m.mm.map.state.engine_state());
            }
            let chats = net_lines::chats(&game.sim);
            let left = if net.is_some() {
                net_lines::dropped_players(&game.sim)
            } else {
                Vec::new()
            };
            // Only film reports read it.
            game.sim.keep_checksum = false;
            // How many ticks this frame runs from here on, this one included: a frame shows the
            // last two, so what only drawing needs is left out of the ones before. (A network
            // game's pace is not known ahead: all are prepared.)
            let left_to_run = if net.is_some() {
                1
            } else {
                (1..limit - stepped)
                    .find(|&n| played + TICK * (n + 1) > sim_clock)
                    .unwrap_or(limit - stepped)
            };
            game.sim.keep_object_history = left_to_run <= 1;
            let events = m2replay::step(&mut game.sim);
            if let Some(g) = ground.as_mut() {
                for edit in events
                    .iter()
                    .filter_map(|e| mandrake_sprites::drawn_world::landscape_edit(e, &game.sim))
                {
                    g.apply(&edit, &sprites);
                }
            }
            if let Some(b) = bars.as_mut() {
                console_lines(&mut game.sim, &mut b.hud, &names, chats, left);
            }
            if let Some(p) = play.as_mut() {
                p.drop_dead(&mut game.sim, bars.as_mut().map(|b| &mut b.hud));
            }
            // A selected unit whose status changed asks for the status bar again (the
            // client's take_status_bar_flags).
            if let Some(p) = play.as_ref().filter(|p| !p.selected.is_empty()) {
                let sel = mandrake_hud::unit_info::selected_monsters(&game.sim.engine, &p.selected);
                if game.sim.engine.take_selection_flags(&sel) {
                    hud_selection = None;
                }
            }
            if o.seed_at == Some(game.sim.current_tick) {
                println!(
                    "seed at tick {}: {:#x}",
                    game.sim.current_tick, game.sim.rng.state
                );
            }
            lap(&mut t, &mut tick_parts[0]);
            let shown = left_to_run <= 2;
            if shown {
                animator.observe(&game.sim);
            } else {
                animator.pass_over(&game.sim);
            }
            if let Some(p) = play.as_mut() {
                p.follow_renamed(animator.renamed());
            }
            if let (Some(m), Some(seen)) = (
                map.as_mut(),
                animator.engine_idle().and_then(|e| e.visibility_buffers()),
            ) {
                m.after_tick(&game.sim, seen);
            }
            lap(&mut t, &mut tick_parts[1]);
            if shown {
                animator.tick_units(game.sim.units.values(), &sprites.unit_visuals);
            }
            if o.scenery {
                scenery_animator.tick(&sprites.scenery_visuals);
            }
            if let Some(m) = &mut model_scene {
                models::Animated::follow(&animated_models, m, &game.sim);
            }
            models::Animated::follow_shadows(&mut animated_models, &game.sim);
            if let Some(field) = particle_field.as_mut() {
                let point = cam_control
                    .observer(&observer, world_frame)
                    .location()
                    .point;
                mandrake_sprites::effects::update_particle_field(
                    field, &game.sim, &game.mesh, 1, point,
                );
            }
            if o.scenery && sprites.set.scenery_objects.follow_world(&game.sim.engine) {
                scenery = static_scenery(&game, &sprites, &scenery_animator);
                scenery_blocks = SceneryBlocks::new(&scenery);
            }
            lap(&mut t, &mut tick_parts[2]);
            let ms = |k: usize| (tick_parts[k] - tick_parts_before[k]).as_secs_f32() * 1000.0;
            if frames >= 30 && ms(0) + ms(1) + ms(2) > 12.0 {
                println!(
                    "slow tick {}: step {:.1}, observe {:.1}, tick_units {:.1} ms",
                    game.sim.current_tick,
                    ms(0),
                    ms(1),
                    ms(2)
                );
            }
            // The narrator's subtitles and the map actions' sounds, placed from the team's
            // visibility as in the client.
            let mut plays = mandrake_hud::console::take_sound_plays(&mut game.sim);
            let visible = animator
                .engine_idle()
                .and_then(|e| e.visibility_buffers())
                .map(|v| v.visible.as_slice());
            match sound.as_ref() {
                Some(s) => s.resolve(&mut plays, &game.sim, visible, &last_view),
                // Without sound the subtitles still go by what the team sees (no listener: any
                // visible subject).
                None => mandrake_hud::map_sound::resolve_nearest_visible(
                    &mut plays,
                    &game.sim.engine,
                    visible,
                    None,
                ),
            }
            if let Some(b) = bars.as_mut() {
                b.hud.print_sound_plays(&plays);
            }
            if let Some(s) = sound.as_mut() {
                let t = Instant::now();
                s.after_tick(&mut game, &events, &plays, visible, &last_view);
                sound_time += t.elapsed();
            }
            played += TICK;
            stepped += 1;
        }
        if let (Some(n), Some(f)) = (net.as_mut(), net_frame) {
            if game.sim.game_over() {
                game.sim.end_recording();
            }
            n.after_batch(&mut game.sim, f.step);
            for event in n.system_events(&mut game.sim) {
                println!("net: {event:?} at tick {}", game.sim.current_tick);
                if let (SystemEvent::Speed { index, .. }, Some(b)) = (event, bars.as_mut()) {
                    b.hud.show_speed_popup(index, popup_now(start));
                }
            }
            if game.sim.engine.game.game_over && !net_over_told {
                net_over_told = true;
                n.map_over();
                println!("net: the game is over at tick {}", game.sim.current_tick);
            }
            if (n.ended() || (net_over_told && n.end_given_up())) && !net_done {
                net_done = true;
                println!(
                    "net: the end barrier is over at tick {}",
                    game.sim.current_tick
                );
                // Without the level's fade (a film) there is nothing more to wait for.
                if map_end.is_none() {
                    break;
                }
            }
        }
        sim_time += ts.elapsed();

        // The camera's steps that are due (independent of the film, which may have ended).
        let now = if o.shots.is_empty() && !o.fast {
            start.elapsed()
        } else {
            shot_clock
        };
        if cam_played + 4 * TICK < now {
            cam_played = now - TICK;
        }
        while cam_played + TICK <= now {
            cam_played += TICK;
            let axes = if o.camera_demo {
                input::demo_axes(cam_played.as_secs_f32())
            } else if play.as_ref().is_some_and(|p| p.refused) {
                Default::default()
            } else {
                let wheel = inp.wheel_axes();
                mandrake_hud::observer_input::sum_axes(&[
                    inp.axes(w as f32, h as f32, o.edge_scroll),
                    wheel,
                ])
            };
            if !user_camera && input::moving(&axes) {
                user_camera = true;
                println!(
                    "camera moved by the player at {:.1} s",
                    cam_played.as_secs_f32()
                );
            }
            if user_camera {
                prev_cam = cam.current_state();
                mandrake_hud::camera_control::step_user_observer(
                    &cam_control,
                    &mut observer,
                    axes,
                    None,
                );
                observer.apply_to(&mut cam, |x, z| {
                    game.mesh.terrain_height_at(half_w - x, z + half_d)
                });
            }
        }
        // Shift+wheel: the next zoom preset (the client's `cycle_zoom_preset`).
        for zoom_in in std::mem::take(&mut inp.zoom_presets) {
            observer.cycle_zoom_preset(zoom_in);
            user_camera = true;
        }
        // A click on the overhead map: the view's centre goes there (the client's
        // `set_observer_location`).
        if let Some(point) = clicks.look_at.take()
            && !cam_control.user_camera_locked()
        {
            let mut loc = cam_control.observer(&observer, world_frame).location();
            loc.point = point;
            cam_control.set_observer_location(loc, &mut observer, world_frame);
            observer.apply_to(&mut cam, |x, z| {
                game.mesh.terrain_height_at(half_w - x, z + half_d)
            });
            prev_cam = cam.current_state();
            user_camera = true;
            println!("overhead map: view centre to {point:?}");
        }
        // Centring on the selection (H, or a preset's double tap): the client's `center_selection`.
        if let Some(in_view_test) = play.as_mut().and_then(|p| p.center.take())
            && !cam_control.user_camera_locked()
        {
            let now_obs = cam_control.observer(&observer, world_frame);
            let aspect = w as f32 / view_h.max(1) as f32;
            let view = cam.view_proj_matrix(aspect);
            let in_view = |p: (i32, i32, i32)| {
                let c = world_frame.from_engine([p.0 as f32, p.1 as f32, p.2 as f32]);
                let row = |r: usize| {
                    (0..3).map(|k| view.cols[k][r] * c[k]).sum::<f32>() + view.cols[3][r]
                };
                let (x, y, w) = (row(0), row(1), row(3));
                w > 0.0 && x.abs() <= w && y.abs() <= w
            };
            let test: Option<&dyn Fn((i32, i32, i32)) -> bool> = in_view_test.then_some(&in_view);
            let selected = play
                .as_ref()
                .map(|p| p.selected.clone())
                .unwrap_or_default();
            if let Some(point) = mandrake_hud::local_input::selection_focus(
                &game.sim.engine,
                &selected,
                now_obs.zoom_factor(),
                test,
            ) {
                cam_control.set_observer_focus(
                    point,
                    now_obs.location().facing.wrapping_sub(0x8000),
                    mandrake_hud::camera_control::view_slope(w, view_h.max(1)),
                    game.sim.current_tick as i32,
                    &mut observer,
                    world_frame,
                );
                observer.apply_to(&mut cam, |x, z| {
                    game.mesh.terrain_height_at(half_w - x, z + half_d)
                });
                prev_cam = cam.current_state();
                user_camera = true;
                println!("centred on the selection at {point:?}");
            }
        }
        if !user_camera {
            follow.update(&game.sim);
            if let Some(t) = follow.target {
                aim_observer(&mut observer, t);
                observer.apply_to(&mut cam, |x, z| {
                    game.mesh.terrain_height_at(half_w - x, z + half_d)
                });
            }
        }
        let view = if user_camera {
            let alpha =
                (now.saturating_sub(cam_played).as_secs_f32() / TICK.as_secs_f32()).clamp(0.0, 1.0);
            cam.interpolate(&prev_cam, alpha)
        } else {
            cam.clone()
        };
        last_view.clone_from(&view);
        let cam = &view;
        let early = frames < 2;
        let ftrace = |step: &str| {
            if early {
                trace(&format!("frame {frames}: {step}"));
            }
        };
        ftrace("ticks stepped; drawing the landscape");
        let td = Instant::now();
        let vp = cam.view_proj_matrix(aspect);
        let eye = cam.eye_position();
        let view_size = (bufs[back].width, bufs[back].height);
        // Whether anything of the ground, or of the models, in view changes.
        let mut changed = (false, false);
        // Under a camera that stands, marks wait a little and the water moves in steps: each
        // time, the ground is drawn again.
        let stands =
            o.shots.is_empty() && (still.as_ref()).is_some_and(|s| s.stands(&vp, eye, view_size));
        let water_wait = stands
            && (wobble.as_ref().zip(water_at))
                .is_some_and(|(w, at)| game.sim.current_tick.wrapping_sub(at) < w.step());
        let water_moves = water_at.is_some() && !water_wait;
        if let Some(g) = ground.as_mut() {
            // A 32-texel square's middle on the ground, and a sphere around the square: half its
            // diagonal, and as much again for the slope and what the camera moves in a frame.
            let c = &vp.cols;
            let row = |r: usize| (c[0][r].powi(2) + c[1][r].powi(2) + c[2][r].powi(2)).sqrt();
            let radius = 6.0;
            let (rx, ry, rw) = (radius * row(0), radius * row(1), radius * row(3));
            let texels_a_cell = land.tex_w as f32 / cols as f32;
            let in_view = |r: m2soft::marks::PixelRect| {
                let (col, line) = (
                    (r.x as f32 + r.width as f32 * 0.5) / texels_a_cell,
                    (r.y as f32 + r.height as f32 * 0.5) / texels_a_cell,
                );
                let p = [
                    half_w - col,
                    game.mesh.terrain_height_at(col, line),
                    line - half_d,
                ];
                let at = |k: usize| c[0][k] * p[0] + c[1][k] * p[1] + c[2][k] * p[2] + c[3][k];
                let w = at(3) + rw;
                w > 0.0 && at(0).abs() <= w + rx && at(1).abs() <= w + ry
            };
            let budget = if o.shots.is_empty() {
                MARKS_A_FRAME
            } else {
                u32::MAX
            };
            marks_new |= g.encode(&mut mag_land, budget, &in_view) > 0;
            if marks_new && (!stands || water_moves || marks_at.elapsed() >= MARKS_WAIT) {
                marks_new = false;
                changed.0 = true;
                change_count[0] += 1;
                marks_at = Instant::now();
            }
        }
        let mag = MaggieSpans { land: &mag_land };
        let frame = &mut bufs[back];
        if let Some(w) = wobble.as_mut().filter(|_| !water_wait) {
            let t = Instant::now();
            let moved = w.apply(
                &mut fast,
                &vp,
                mandrake_sprites::media::local_time(game.sim.current_tick),
            );
            changed.0 |= moved;
            if moved {
                water_at = Some(game.sim.current_tick);
            } else if !stands {
                water_at = None;
            }
            change_count[1] += u32::from(moved);
            wobble_time += t.elapsed();
        }
        if let Some(m) = &mut model_scene {
            let moved = m.changed_in_view(&vp);
            changed.1 = moved;
            change_count[2] += u32::from(moved);
        }
        let plan = still
            .as_mut()
            .map_or(Plan::Draw, |s| s.plan(&vp, eye, view_size, changed));
        let cc = m2soft::cycle_count();
        let covered = plan == Plan::Restore || fast.covers_view(&vp, eye);
        if o.cover_check {
            frame.pixels_mut().fill(MAGENTA);
        } else if !covered {
            frame.clear();
        }
        land_cycles[3] += u64::from(m2soft::cycle_count().wrapping_sub(cc));
        covered_frames += u32::from(covered);
        if let (Some(f), Some(p)) = (&fog, &mut fog_pass) {
            p.begin_view(f, frame, &vp.cols);
        }
        // The models' surfaces in the ground, then their reflections, drawn between the landscape's
        // water and its dry land.
        let mut reflect = |frame: &mut Frame16| {
            if let Some(m) = model_scene.as_mut() {
                if ground_models {
                    let ms = m.draw_ground(frame, &vp, cam.eye_position());
                    model_tris += u64::from(ms.triangles);
                }
                if mirrored.is_empty() {
                    return;
                }
                let ms =
                    m.draw_reflections(frame, &vp, cam.eye_position(), &mirrored, mirror_shade);
                model_tris += u64::from(ms.triangles);
                model_reflection_tris += u64::from(ms.triangles);
            }
        };
        let ls = if let (Plan::Restore, Some(s)) = (plan, &still) {
            s.restore(frame);
            Default::default()
        } else {
            draw_landscape_split(
                &land,
                &fast,
                &vp,
                &mut scratch,
                frame,
                Some(&mag),
                (ground_models || !mirrored.is_empty())
                    .then_some(&mut reflect as m2soft::fast::Between<'_>),
            )
        };
        if o.cover_check {
            // Maggie's last span tail first, or its last pixels read as undrawn.
            mag.finish();
            let n = frame.pixels().iter().filter(|&&p| p == MAGENTA).count();
            if n > 0 && uncovered.0 < 8 {
                let fw = frame.width as usize;
                let at: Vec<_> = (frame.pixels().iter().enumerate())
                    .filter(|(_, p)| **p == MAGENTA)
                    .take(8)
                    .map(|(i, _)| (i % fw, i / fw))
                    .collect();
                eprintln!("frame {frames}: {n} undrawn at {at:?}");
            }
            if n > 0 && covered {
                covered_but_undrawn += 1;
            }
            if n > 0 {
                uncovered.0 += 1;
                uncovered.1 += n as u64;
                uncovered.2 = uncovered.2.max(n);
            }
        }
        for (t, c) in land_cycles.iter_mut().zip(ls.cycles) {
            *t += u64::from(c);
        }
        land_pixels += ls.pixels;
        land_tris += u64::from(ls.triangles_drawn);
        land_sorted += u64::from(ls.triangles_sorted);
        land_fog += u64::from(ls.fog_cycles);
        land_fog_clip[0] += u64::from(ls.fog_clipped[0]);
        land_fog_clip[1] += u64::from(ls.fog_clipped[1]);
        draw_time += td.elapsed();
        ftrace("landscape drawn");
        let tsp = Instant::now();
        if let Some(new_rows) = sprites.set.team_cache_update(&game.sim) {
            let tt = Instant::now();
            team_store = Some(SpriteSource::new(
                &new_rows,
                o.cpu_sprites,
                o.sprite_layout,
                cache.as_deref(),
            ));
            println!(
                "team colours {} ms: {}",
                tt.elapsed().as_millis(),
                team_store
                    .as_ref()
                    .map(|t| t.describe())
                    .unwrap_or_default()
            );
            sprites.team_cache_atlas = Some(Box::new(new_rows.frame_table()));
        }
        let ahead = (sim_clock.saturating_sub(played)).as_secs_f32() / TICK.as_secs_f32();
        animator.set_fraction(frame_fraction(if ended || !o.shots.is_empty() {
            1.0
        } else {
            ahead
        }));
        let mut t = Instant::now();
        // Units and objects (projectiles, effects) that project well outside the screen are not
        // drawn: their sprites are not made. The margin at the sides and below is for sprites
        // standing up from their feet and for wide ones; above, it is wider, for the glow on the
        // ground under something flying out of view.
        let on_screen = |p: [f32; 3]| {
            let m = &vp.cols;
            let c = |r: usize| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
            let w = c(3);
            let y = c(1);
            w > 0.0 && c(0).abs() <= 1.4 * w && y <= 2.0 * w && y >= -1.8 * w
        };
        let kept = Cull::new(&on_screen, &vp);
        drawn_world_kept_into(
            &game.sim,
            &animator,
            &sprites,
            cull.then_some(kept),
            &mut world,
        );
        lap(&mut t, &mut frame_parts[0]);
        ftrace("drawn world built");
        billboards.clear();
        ground_overlays.clear();
        let bc = m2soft::cycle_count();
        generate_unit_billboards_into(
            &game.mesh,
            &world,
            cam,
            &animator,
            &sprites,
            (w, view_h),
            &iface,
            None,
            false,
            None,
            None,
            Some(&mut unit_shadows),
            0,
            None,
            &mut billboards,
            // The objects' overlays (glows) and the monsters' shadows.
            (o.glow || o.shadows).then_some(ShadowList {
                list: &mut ground_overlays,
                monsters: o.shadows,
            }),
        );
        if let Some(p) = &play {
            let now = mandrake_sprites::media::local_time(game.sim.current_tick);
            billboards.extend(sprites.marker_billboards(&p.marks, now, &game.sim));
        }
        let bc1 = m2soft::cycle_count();
        bb_parts[0] += u64::from(bc1.wrapping_sub(bc));
        // Scenery near the screen: a narrower margin than the units' (every listed sprite is
        // sorted and placed in the engine's view, drawn or not). A sprite stands up from its
        // position, so more is kept below the screen than above it.
        let near_screen = |p: [f32; 3]| {
            let m = &vp.cols;
            let c = |r: usize| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
            let (w, y) = (c(3), c(1));
            w > 0.0 && c(0).abs() <= 1.3 * w && y <= 1.05 * w && y >= -1.8 * w
        };
        if cull {
            scenery_blocks.states(&vp, &mut block_state);
            billboards.extend(
                scenery
                    .iter()
                    .zip(&scenery_blocks.of)
                    .filter(|&(b, &k)| match block_state[usize::from(k)] {
                        BlockState::In => true,
                        BlockState::Out => false,
                        BlockState::Edge => near_screen(b.position),
                    })
                    .map(|(b, _)| *b),
            );
        } else {
            billboards.extend(scenery.iter().copied());
        }
        let bc2 = m2soft::cycle_count();
        bb_parts[1] += u64::from(bc2.wrapping_sub(bc1));
        let (dynamic, _, _) = if !o.scenery {
            Default::default()
        } else {
            generate_scenery_billboards_with_options(
                &game.mesh,
                &sprites,
                mandrake_sprites::media::local_time(game.sim.current_tick),
                SceneryView {
                    camera: mandrake_sprites::scenery::engine_ground_point(
                        &game.mesh,
                        [cam.eye_position()[0], cam.eye_position()[2]],
                    ),
                    animator: &scenery_animator,
                    history_shape: shows_history_shape(animator.fraction()),
                },
                SceneryPart::Dynamic,
                false,
                false,
            )
        };
        // Filtered in place and appended in one bulk copy: an `extend` over a filter moves each
        // 112-byte instance through several temporaries (one memcpy call each on the 68k).
        let mut dynamic = dynamic;
        if cull {
            dynamic.retain(|b| near_screen(b.position));
        }
        billboards.append(&mut dynamic);
        bb_parts[2] += u64::from(m2soft::cycle_count().wrapping_sub(bc2));
        // The CPU's rain: the drops as lines on the screen, drawn after the sprites.
        streaks.clear();
        if let Some(field) = particle_field.as_ref().filter(|f| f.active() > 0)
            && rain_art.is_some()
            && let Some(p) = sprites.particle_sprites.as_ref()
        {
            let view = mandrake_sprites::region_view::engine_region_view(
                cam,
                &game.mesh,
                (w, h),
                (view_top as i32, (h - view_top - view_h) as i32),
            );
            // The ground's height at a point: the height of its cell's corner (a drop below it is
            // inside the hill).
            let ground = |x: i32, y: i32| {
                game.mesh
                    .elevation_at((x >> 9) as usize, (y >> 9) as usize)
                    .map_or(i32::MIN, i32::from)
            };
            let sc = m2soft::cycle_count();
            streak_stats[1] += field.active().max(0) as u64;
            let wind = game.sim.engine.wind.as_ref().map(|w| w.velocity);
            if o.rain_near {
                // About as many drops in view as the field shows on cr01 (90 for 47 particles).
                let count = field.active().max(0) as usize * 2;
                let time =
                    i64::from(game.sim.current_tick) * 65536 + i64::from(animator.fraction());
                near_rain.streaks(
                    field,
                    &view,
                    &ground,
                    p,
                    time,
                    wind,
                    RAIN_REACH,
                    count,
                    &mut streaks,
                );
            } else {
                field.screen_streaks(
                    &view,
                    &ground,
                    p,
                    animator.fraction(),
                    wind,
                    (
                        i32::from(game.mesh.cell_width) << 9,
                        i32::from(game.mesh.cell_height) << 9,
                    ),
                    RAIN_REACH,
                    &mut streaks,
                );
            }
            streak_stats[0] += u64::from(m2soft::cycle_count().wrapping_sub(sc));
        }
        // The view region is built only when there are particles to list (it costs ~16 ms).
        if let Some(field) = particle_field.as_ref().filter(|f| f.active() > 0)
            && rain_art.is_none()
            && let Some((view, region)) = mandrake_sprites::region_view::frame_view_parts(
                cam,
                &game.mesh,
                sprites.scenery_objects.media.as_deref(),
                (w, h),
                (view_top as i32, (h - view_top - view_h) as i32),
                mandrake_sprites::media::local_time(game.sim.current_tick),
            )
        {
            let mut drops = mandrake_sprites::effects::particle_billboards(
                field,
                &sprites,
                &game.sim,
                cam,
                &game.mesh,
                (&view, &region),
                animator.fraction(),
            );
            if cull {
                drops.retain(|b| near_screen(b.position));
            }
            billboards.append(&mut drops);
        }
        lap(&mut t, &mut frame_parts[1]);
        finish_sprites_into(&mut billboards, cam, &mut pass_scratch, &mut order);
        lap(&mut t, &mut frame_parts[2]);
        ftrace("sprite list sorted");
        // The fires' glows and the units' shadows on the ground, over the landscape and under
        // everything else.
        let (mut any_glow, mut any_shadow) = (false, false);
        let cc = m2soft::cycle_count();
        // The animated models' shadows (windmills' sails, gates) go in with the units' shadows:
        // the client paints them into the landscape texels each time their frame changes.
        let anim_shadows = models::Animated::shadows(&animated_models)
            .filter(|_| o.shadows)
            .map(|(x, y, width, height, pixels)| {
                let glow = m2soft::glow::Glow {
                    x,
                    y,
                    width,
                    height,
                    pixels,
                    intensity: 0xffff,
                };
                (false, glow)
            });
        let object_overlays = ground_overlays
            .iter()
            .map(ObjectShadow::overlay)
            .filter_map(|g| {
                use mandrake_view::landscape::OverlayMode;
                let lighten = match g.mode {
                    OverlayMode::Lighten if o.glow => true,
                    OverlayMode::Darken if o.shadows => false,
                    _ => return None,
                };
                let glow = m2soft::glow::Glow {
                    x: g.x,
                    y: g.y,
                    width: g.width.max(0) as u16,
                    height: g.height.max(0) as u16,
                    pixels: g.pixels,
                    intensity: g.intensity,
                };
                Some((lighten, glow))
            });
        for (lighten, glow) in object_overlays.chain(anim_shadows) {
            let (mask, any) = if lighten {
                (&mut glow_mask, &mut any_glow)
            } else {
                (&mut shadow_mask, &mut any_shadow)
            };
            if mask
                .as_ref()
                .is_some_and(|m| !m.fits(frame.width, frame.height))
            {
                *mask = None;
            }
            let mask =
                mask.get_or_insert_with(|| m2soft::glow::GlowMask::new(frame.width, frame.height));
            if !*any {
                mask.begin(&vp);
            }
            let gc = m2soft::cycle_count();
            let laid = mask.add(&vp, &glow, &|x, y| {
                let (c, r) = (x as f32 / 512.0, y as f32 / 512.0);
                [half_w - c, game.mesh.terrain_height_at(c, r), r - half_d]
            });
            let spent = u64::from(m2soft::cycle_count().wrapping_sub(gc));
            if let Some(n) = laid {
                glow_pixels += u64::from(n);
                glow_laid += 1;
                glow_each[1] += spent;
            } else {
                glow_each[0] += spent;
            }
            glow_count += 1;
            *any = true;
        }
        glow_cycles[0] += u64::from(m2soft::cycle_count().wrapping_sub(cc));
        // A picture to keep has the models but not the shadows: they come first.
        let mut draw_models = |scene: &mut Option<ModelScene>, frame: &mut Frame16| {
            let Some(m) = scene else {
                return;
            };
            let ms = m.draw(frame, &vp, eye);
            model_tris += u64::from(ms.triangles);
            model_spans += u64::from(ms.spans);
            model_float_tris += u64::from(ms.float_triangles);
            model_float_spans += u64::from(ms.float_spans);
            for (t, c) in model_cycles.iter_mut().zip(ms.cycles) {
                *t += u64::from(c);
            }
        };
        if matches!(plan, Plan::Keep | Plan::Ground)
            && let Some(s) = &mut still
        {
            mag.finish();
            if plan == Plan::Ground {
                s.models_over(frame, model_scene.as_ref());
            } else {
                draw_models(&mut model_scene, frame);
                mag.finish();
            }
            s.save(frame);
        }
        if any_glow || any_shadow {
            // Maggie's last landscape span lands before the CPU changes the frame.
            let cc = m2soft::cycle_count();
            mag.finish();
            glow_cycles[1] += u64::from(m2soft::cycle_count().wrapping_sub(cc));
            let cc = m2soft::cycle_count();
            if plan != Plan::Draw
                && let Some(s) = &mut still
            {
                let masks = [
                    any_shadow.then_some(&shadow_mask),
                    any_glow.then_some(&glow_mask),
                ];
                for mask in masks.into_iter().flatten().flatten() {
                    s.note(mask, frame);
                }
            }
            if any_shadow && let Some(mask) = &mut shadow_mask {
                mask.apply(frame, &shadow_light);
            }
            if any_glow && let Some(mask) = &mut glow_mask {
                mask.apply(frame, &glow_light);
            }
            glow_cycles[2] += u64::from(m2soft::cycle_count().wrapping_sub(cc));
        }
        if plan == Plan::Draw {
            draw_models(&mut model_scene, frame);
        } else if let Some(s) = &mut still {
            s.uncover(frame, model_scene.as_ref());
        }
        lap(&mut t, &mut frame_parts[4]);
        let is_water = |x: f32, z: f32| {
            water_media.as_ref().is_some_and(|m| {
                m.submerged_surface(((half_w - x) * 512.0) as i32, ((z + half_d) * 512.0) as i32)
                    .is_some()
            })
        };
        let water = m2soft::sprites::Water {
            is_water: &is_water,
            time: mandrake_sprites::media::local_time(game.sim.current_tick),
        };
        if let Some(p) = &mut fog_pass {
            p.start_sprites();
        }
        let stats = draw_sprites(
            frame,
            &vp,
            &billboards,
            &order,
            (store.sprites(), Some(&soft)),
            team_store.as_ref().map(|t| t.sprites()),
            (
                model_scene.as_mut().and_then(|m| m.depth_band()),
                water_media.is_some().then_some(&water),
            ),
        );
        if let Some(p) = &mut fog_pass {
            // The landscape's, the models' and the sprites' last spans land first.
            mag.finish();
            let cc = m2soft::cycle_count();
            p.apply(frame);
            fog_cycles += u64::from(m2soft::cycle_count().wrapping_sub(cc));
            m2soft::fog::end();
        }
        if let Some(p) = &play
            && let Some(colors) = &sprites.set.interface_colors
            && let Some(band) = p.band()
        {
            billboards.extend(mandrake_sprites::overlays::band_rectangle_overlays(
                band,
                colors,
                (w, view_h),
            ));
        }
        if let Some(art) = &rain_art {
            let rc = m2soft::cycle_count();
            let r = m2soft::rain::draw_rain(frame, &streaks, art);
            rain_cycles += u64::from(m2soft::cycle_count().wrapping_sub(rc));
            rain_drops += u64::from(r.drops);
            rain_pixels += u64::from(r.pixels);
        }
        m2soft::sprites::draw_interface_rects(frame, &billboards);
        sprite_count += u64::from(stats.drawn);
        blended_count += u64::from(stats.blended);
        reflection_count += u64::from(stats.reflections);
        billboard_count += billboards.len() as u64;
        lap(&mut t, &mut frame_parts[3]);
        sprite_time += tsp.elapsed();
        ftrace("sprites drawn");
        let tb = Instant::now();
        // The interface's steps this frame, for the slow-frame report: console and scores,
        // overlay update, overlay draw, map, bars update, bars draw.
        let mut ui_ms = [0f32; 6];
        let mut ti = Instant::now();
        let mut step = |k: usize| {
            ui_ms[k] = ti.elapsed().as_secs_f32() * 1000.0;
            ti = Instant::now();
        };
        if let Some(b) = bars.as_mut() {
            let hud = &mut b.hud;
            // The selected units' status and portraits on the status bar.
            if let Some(p) = play.as_ref()
                && hud_selection.as_ref() != Some(&p.selected)
            {
                hud.set_selection(&game.sim.engine, &p.selected);
                hud_selection = Some(p.selected.clone());
            }
            hud.update_console(mandrake_sprites::media::local_time(game.sim.current_tick));
            // The Pause button stays pressed while a dialog holds the game; a network game the
            // host has paused says so, as nothing else would show why it stopped.
            let host_paused = net.is_some() && game.sim.net_paused();
            hud.set_paused(paused || host_paused);
            hud.stop_line = mandrake_hud::console::stop_text(&game.sim)
                .or_else(|| host_gone.as_ref().map(|(_, line)| line.clone()))
                .or_else(|| host_paused.then(|| b"SERVER PAUSED".to_vec()));
            let keyed = o.scores
                || scores_toggled
                || inp.controls.is_held(
                    mandrake_conf::controls::ControlAction::ShowScores,
                    &inp.keys,
                );
            hud.update_scores(&game.sim, &names, keyed);
            let (held, shift_up, caps) = inp.chat_backlog();
            hud.display_chat_action(held, shift_up, caps);
            let keys = inp.controls.is_held(
                mandrake_conf::controls::ControlAction::ShowKeyBindings,
                &inp.keys,
            );
            if keys != hud.key_rows().is_some() {
                mandrake_hud::key_bindings::set_myth2_rows(hud, keys.then_some(&inp.controls));
            }
            hud.fps.frame_presented(start.elapsed().as_millis() as u32);
            hud.update_speed_popup(popup_now(start));
            step(0);
            overlays.update(hud);
            if let Some(p) = play.as_mut() {
                p.sync_inventory_bar(&game.sim, Some(&mut *hud));
                overlays.set_menu(hud, p.menu_rows(&game.sim, hud, &names));
            }
            step(1);
            overlays.draw(hud, frame);
            step(2);
            if let Some(m) = map.as_mut() {
                let tm = Instant::now();
                let vf = hud.view_frame();
                m.update(
                    &game.sim,
                    &world.blips,
                    (vf.right - vf.left, vf.bottom - vf.top),
                );
                let eye = world_frame.to_engine(cam.eye_position());
                let target = world_frame.to_engine(cam.target);
                m.draw(
                    frame,
                    vf,
                    (eye[0] as i32, eye[1] as i32),
                    (target[0] as i32, target[1] as i32),
                );
                let t = tm.elapsed();
                map_time += t;
                if frames >= 30 {
                    map_worst = map_worst.max(t);
                }
            }
            step(3);
            b.update();
            step(4);
            b.draw(frame, back);
            step(5);
        }
        // The save prompt's snapshot and a save, from the game's picture under any dialog.
        if want_snapshot || pending_save.is_some() {
            let snapshot = save::snapshot(frame, view_top as usize, view_h as usize);
            if let Some(m) = menus.as_deref_mut() {
                if std::mem::take(&mut want_snapshot) {
                    m.snapshot_taken(snapshot.clone());
                }
                if let Some(name) = pending_save.take() {
                    let header = mandrake_hud::snapshot::saved_game_header(
                        &cam_control.observer(&observer, world_frame),
                        bars.as_ref()
                            .map(|b| b.hud.console_lines.cached())
                            .unwrap_or_default(),
                    );
                    let data = rec
                        .as_ref()
                        .map(|r| r.saved_game(&game.sim, &header, &snapshot));
                    if m.save_game(&name, data) {
                        println!(
                            "saved at tick {}, seed {:#x}",
                            game.sim.current_tick, game.sim.rng.state
                        );
                        if let (Some(line), Some(b)) = (pending_save_line.take(), bars.as_mut()) {
                            let now = mandrake_sprites::media::local_time(game.sim.current_tick);
                            b.hud.print_game_sound_line(line, now);
                        }
                    }
                }
            }
        }
        if let Some(m) = menus.as_deref_mut()
            && m.overlay_open()
            && m.draw_overlay(frame)
            && let Some(b) = bars.as_mut()
        {
            // The dialog may cover the bars, which a buffer otherwise keeps from frame to frame.
            b.forget(back);
        }
        let end_alpha = map_end.as_ref().map_or(0.0, |end| end.alpha());
        if end_alpha > 0.0 {
            fade_to_black(frame.screen_pixels_mut(), end_alpha);
            if let Some(b) = bars.as_mut() {
                b.forget(back);
            }
        }
        bar_time += tb.elapsed();
        let tp = Instant::now();
        screen.present(frame);
        if let Some(end) = map_end.as_mut() {
            end.frame_presented(end_alpha);
        }
        ftrace("frame shown");
        show_time += tp.elapsed();
        let now = [sim_time, draw_time, sprite_time, bar_time];
        if frames >= 30 {
            let t = frame_start.elapsed();
            frame_worst = frame_worst.max(t);
            if t > Duration::from_millis(50) {
                slow_frames += 1;
                let ms = |k: usize| (now[k] - at_start[k]).as_secs_f64() * 1000.0;
                println!(
                    "slow frame {frames} (tick {}): {:.1} ms; {} ticks {:.1}, landscape {:.1}, \
                     sprites {:.1}, interface {:.1} {ui_ms:.1?}",
                    game.sim.current_tick,
                    t.as_secs_f64() * 1000.0,
                    game.sim.current_tick - ticks_at_start,
                    ms(0),
                    ms(1),
                    ms(2),
                    ms(3)
                );
            }
        }
        at_start = now;
        ticks_at_start = game.sim.current_tick;
        frame_start = Instant::now();
        frames += 1;
        if input & 2 != 0 {
            write_shot(&o.shot, frame)?;
        }
        if shots
            .next_if(|&t| ended || t <= game.sim.current_tick)
            .is_some()
        {
            write_shot(&format!("{}.{}.ppm", o.shot, game.sim.current_tick), frame)?;
            print_camera(game.sim.current_tick, &last_view);
            if ended || shots.peek().is_none() {
                break;
            }
        }
        back = (back + 1) % 3;
        if window.0.elapsed() >= Duration::from_secs(5) {
            let f = frames - window.1;
            println!(
                "tick {}: {:.1} fps",
                game.sim.current_tick,
                f64::from(f) / window.0.elapsed().as_secs_f64()
            );
            window = (Instant::now(), frames);
        }
    }
    if let Some(n) = net.take() {
        let (received, sent) = n.counts();
        println!(
            "net: left at tick {}: {received} commands received, {sent} sent, {} out of sync",
            game.sim.current_tick,
            game.sim.out_of_sync.len()
        );
        match menus {
            // A finished game with the host still there: the menus keep the connection.
            Some(m) if net_done && !n.host_lost() => m.net_resume(n.into_core()),
            _ => n.leave(),
        }
    }
    if let Some(s) = sound.as_mut() {
        s.stop();
    }
    drop(sound);
    drop(screen);
    if !bufs.iter().all(Frame16::guards_ok) {
        return Err("the frame's guard words were overwritten".into());
    }
    let secs = start.elapsed().as_secs_f64();
    let per = |d: Duration| d.as_secs_f64() * 1000.0 / f64::from(frames.max(1));
    println!(
        "{frames} frames in {secs:.1} s: {:.1} fps; per frame sim {:.1} ms, draw {:.1} ms, \
         sprites {:.1} ms ({:.0} drawn of {:.0}), interface {:.2} ms (map {:.2}, at most {:.1}), show {:.1} ms; {} ticks, {late_ticks} times behind",
        f64::from(frames) / secs,
        per(sim_time),
        per(draw_time),
        per(sprite_time),
        sprite_count as f64 / f64::from(frames.max(1)),
        billboard_count as f64 / f64::from(frames.max(1)),
        per(bar_time),
        per(map_time),
        map_worst.as_secs_f64() * 1000.0,
        per(show_time),
        game.sim.current_tick
    );
    println!(
        "blended sprites (smoke, snow): {:.1} a frame; reflections {:.1} a frame, model \
         reflection triangles {:.1}",
        blended_count as f64 / f64::from(frames.max(1)),
        reflection_count as f64 / f64::from(frames.max(1)),
        model_reflection_tris as f64 / f64::from(frames.max(1))
    );
    if let Some(s) = &still {
        let [drawn, kept, ground, restored] = s.count;
        println!(
            "still view: {drawn} frames drawn, {kept} kept, {ground} with new ground, {restored} copied back; changed by marks \
             {}, water {}, models {}",
            change_count[0], change_count[1], change_count[2]
        );
    }
    println!(
        "glows and shadows: {:.1} a frame, {:.1} of them on screen, {:.0} mask pixels a frame; ms a frame: \
         {:.2} laying them, {:.2} waiting for Maggie, {:.2} colouring",
        glow_count as f64 / f64::from(frames.max(1)),
        glow_laid as f64 / f64::from(frames.max(1)),
        glow_pixels as f64 / f64::from(frames.max(1)),
        glow_cycles[0] as f64 / 99_200.0 / f64::from(frames.max(1)),
        glow_cycles[1] as f64 / 99_200.0 / f64::from(frames.max(1)),
        glow_cycles[2] as f64 / 99_200.0 / f64::from(frames.max(1))
    );
    for (name, m) in [("glow", &glow_mask), ("shadow", &shadow_mask)] {
        if let Some(m) = m {
            let f = f64::from(frames.max(1));
            println!(
                "{name} mask: {:.1} rows, {:.1} pixels walked, {:.1} triangle glows a frame",
                m.walked[0] as f64 / f,
                m.walked[1] as f64 / f,
                m.walked[2] as f64 / f
            );
            let p = m.parts.map(|c| c as f64 / 99.2 / f);
            println!(
                "{name} add, us a frame: cull {:.0}, image cache {:.0}, corners {:.0}, stamp {:.0}, \
                 {:.1} specks {:.0}",
                p[0],
                p[1],
                p[2],
                p[3],
                m.specks[0] as f64 / f,
                m.specks[1] as f64 / 99.2 / f
            );
        }
    }
    println!(
        "glow cost: {:.1} us off screen, {:.1} us laid, each",
        glow_each[0] as f64 / 99.2 / (glow_count - glow_laid).max(1) as f64,
        glow_each[1] as f64 / 99.2 / glow_laid.max(1) as f64
    );
    println!(
        "slowest frame {:.1} ms; {slow_frames} frames over 50 ms",
        frame_worst.as_secs_f64() * 1000.0
    );
    if rain_art.is_some() {
        println!(
            "rain per frame: {:.0} drops, {:.0} pixels (CPU), drawn in {:.2} ms",
            rain_drops as f64 / f64::from(frames.max(1)),
            rain_pixels as f64 / f64::from(frames.max(1)),
            rain_cycles as f64 / 99_200.0 / f64::from(frames.max(1))
        );
    }
    println!(
        "landscape per frame: {:.0} pixels ({:.2} times the view), {:.0} triangles",
        land_pixels as f64 / f64::from(frames.max(1)),
        land_pixels as f64 / f64::from(frames.max(1)) / f64::from(w * view_h),
        land_tris as f64 / f64::from(frames.max(1))
    );
    println!(
        "landscape: {:.0} triangles sorted a frame, fog depths {:.2} ms ({:.1} clipped first, {:.2} ms)",
        land_sorted as f64 / f64::from(frames.max(1)),
        land_fog as f64 / 99_200.0 / f64::from(frames.max(1)),
        land_fog_clip[1] as f64 / f64::from(frames.max(1)),
        land_fog_clip[0] as f64 / 99_200.0 / f64::from(frames.max(1))
    );
    let rc = m2soft::fog::raster_counts();
    println!(
        "fog raster: {:.0} rows, {:.0} cells a frame",
        f64::from(rc[0]) / f64::from(frames.max(1)),
        f64::from(rc[1]) / f64::from(frames.max(1))
    );
    println!(
        "rain streaks: {:.2} ms a frame, {:.0} particles alive",
        streak_stats[0] as f64 / 99_200.0 / f64::from(frames.max(1)),
        streak_stats[1] as f64 / f64::from(frames.max(1))
    );
    {
        let f = 99_200.0 * f64::from(frames.max(1));
        println!(
            "billboards, ms a frame: units {:.2}, static scenery {:.2}, dynamic scenery {:.2}",
            bb_parts[0] as f64 / f,
            bb_parts[1] as f64 / f,
            bb_parts[2] as f64 / f
        );
    }
    println!("clear skipped in {covered_frames} frames of {frames}");
    if wobble.is_some() {
        println!(
            "water wobble: {:.2} ms a frame",
            wobble_time.as_secs_f64() * 1000.0 / f64::from(frames.max(1))
        );
    }
    if o.cover_check {
        println!("covered frames with undrawn pixels: {covered_but_undrawn}");
        println!(
            "cover check: {} frames with undrawn pixels, {} in all, at most {} in one",
            uncovered.0, uncovered.1, uncovered.2
        );
    }
    if fog_cycles > 0 {
        println!(
            "fog pass per frame: {:.2} ms",
            fog_cycles as f64 / 99_200.0 / f64::from(frames.max(1))
        );
    }
    if land_cycles[0] > 0 {
        let ms = |c: u64| c as f64 / 99_200.0 / f64::from(frames.max(1));
        println!(
            "landscape phases per frame: clear {:.2} ms, tiles {:.2}, sort {:.2}, triangles {:.2}",
            ms(land_cycles[3]),
            ms(land_cycles[0]),
            ms(land_cycles[1]),
            ms(land_cycles[2])
        );
    }
    let ticks = f64::from(game.sim.current_tick.max(1) as u32);
    let per_tick = |d: Duration| d.as_secs_f64() * 1000.0 / ticks;
    println!(
        "per tick: step {:.2} ms, animator observe {:.2} ms, tick_units {:.2} ms, sound {:.2} ms; \
         per frame: drawn_world {:.2} ms, billboards {:.2} ms, sort {:.2} ms, models {:.2} ms \
         ({} triangles, {} spans), draw {:.2} ms",
        per_tick(tick_parts[0]),
        per_tick(tick_parts[1]),
        per_tick(tick_parts[2]),
        per_tick(sound_time),
        per(frame_parts[0]),
        per(frame_parts[1]),
        per(frame_parts[2]),
        per(frame_parts[4]),
        model_tris / u64::from(frames.max(1)),
        model_spans / u64::from(frames.max(1)),
        per(frame_parts[3]),
    );
    if model_cycles.iter().any(|&c| c > 0) {
        let ms = |c: u64| c as f64 / 99_200.0 / f64::from(frames.max(1));
        println!(
            "models per frame: transform {:.2} ms, depth clear {:.2} ms, triangles {:.2} ms \
             ({} by the float walker, {} spans)",
            ms(model_cycles[0]),
            ms(model_cycles[1]),
            ms(model_cycles[2]),
            model_float_tris / u64::from(frames.max(1)),
            model_float_spans / u64::from(frames.max(1)),
        );
    }
    if let Some(g) = &ground {
        println!("{}", g.report(frames));
    }
    if let Some(b) = &hands {
        println!("bot: {} orders given, {} dropped", b.given, b.dropped);
    }
    print_camera(game.sim.current_tick, &last_view);
    if !o.shots.is_empty() {
        return Ok(Outcome::Quit);
    }
    write_shot(&o.shot, &bufs[(back + 2) % 3])?;
    Ok(match level_end {
        Some(end) => Outcome::Ended(Box::new(end)),
        None if dropped => Outcome::Dropped,
        None => Outcome::Quit,
    })
}

/// A frame's camera and tick, as the client's --view-camera and --ticks take them.
fn print_camera(tick: u32, view: &Camera) {
    println!(
        "camera: --ticks {tick} --view-camera {},{},{},{},{},{}",
        view.target[0], view.target[1], view.target[2], view.distance, view.yaw, view.pitch
    );
}

fn write_shot(path: &str, frame: &Frame16) -> Result<(), String> {
    std::fs::write(path, frame.ppm()).map_err(|e| format!("{path}: {e}"))
}

use screen::Screen;

/// RGB565 magenta for `--cover-check` (a texel of exactly this colour would be counted too: an
/// over-count, never an under-count).
const MAGENTA: u16 = 0xf81f;

/// Where the campaign progress is kept: `--progress FILE`, else beside the tile cache (never in the
/// game's own folders, as the client), none with `--cache off` and no `--progress`.
fn progress_path(o: &Opts) -> Option<std::path::PathBuf> {
    if let Some(p) = &o.progress {
        return Some(p.into());
    }
    match o.cache.as_deref() {
        Some("off") => None,
        Some(dir) => Some(Path::new(dir).join("progress.txt")),
        None => Some(Path::new(&o.data).join("m2cache").join("progress.txt")),
    }
}

/// `--cutscene NAME`: one cutscene on its own screen.
fn play_cutscene(data: &Path, name: &str, sound: bool) -> Result<(), String> {
    let mut frames: [Frame16; 3] = [0; 3].map(|_| Frame16::new(640, 480));
    let mut display = Screen::open(&frames[2])?;
    let arne = sound.then(arne::ArneDevice::new);
    let mut back = 0;
    let t = Instant::now();
    let played = cutscene::play(
        data,
        name,
        Some(&mut display),
        &mut frames,
        &mut back,
        arne.as_ref(),
    )?;
    drop(display);
    match played {
        None => println!("cutscene {name}: no film in {}/cutscenes", data.display()),
        Some(p) => println!(
            "cutscene {name}: {} frames, {} shown, in {:.1} s{}; per frame decode {:.2} ms, convert {:.2} ms",
            p.frames,
            p.shown,
            t.elapsed().as_secs_f32(),
            if p.skipped { " (skipped)" } else { "" },
            p.decode.as_secs_f64() * 1000.0 / f64::from(p.frames.max(1)),
            p.convert.as_secs_f64() * 1000.0 / f64::from(p.shown.max(1)),
        ),
    }
    Ok(())
}

fn main() -> ExitCode {
    #[cfg(target_arch = "m68k")]
    {
        unsafe extern "C" {
            fn __amiga_rt_stack_fill(size: *mut u32);
        }
        let mut size = 0u32;
        // SAFETY: fills the task's own unused stack below the current frame, for `--log`'s
        // "stack untouched" (about 3 ms for the 2 MB stack).
        unsafe { __amiga_rt_stack_fill(&mut size) };
    }
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--smoke-test") {
        let (Some(data), Some(bg), Some(prefix)) = (args.get(1), args.get(i + 1), args.get(i + 2))
        else {
            eprintln!("usage: m2view DATA_DIR --smoke-test BACKGROUND.ppm OUT_PREFIX");
            return ExitCode::FAILURE;
        };
        return match smoketest::run(data, bg, prefix) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    match parse_args().and_then(|o| {
        // The step log from the first step: a hang before the game loads shows in it too.
        if let Some(path) = &o.log {
            let _ = std::fs::remove_file(path);
            let _ = TRACE.set(path.clone());
        }
        trace("arguments read");
        // The game's arrow for every screen; the system's pointer if the tags lack it.
        if let Some(p) = pointer::load(Path::new(&o.data)) {
            screen::set_pointer(&p);
        }
        trace("pointer loaded");
        {
            let (a, t) = m2soft::maggie::sink_info();
            trace(&format!("Maggie sink at {a:08x}, memory type {t:x}"));
        }
        if let Some(name) = &o.cutscene {
            if o.menu_headless {
                return cutscene::hash(Path::new(&o.data), name);
            }
            return play_cutscene(Path::new(&o.data), name, o.sound);
        }
        if !o.menu {
            return run(o, None, None).map(drop);
        }
        let data = Path::new(&o.data).to_path_buf();
        let progress = progress_path(&o);
        let mut menus = menu::Menus::open(&data, progress.as_deref())?;
        menus.net_demo = o.menu_net_join.clone();
        menus.net_demo_host = o.menu_net_host;
        menus.net_demo_minutes = o.menu_net_minutes;
        menus.bot = o.bot.then(|| menu::BotRun::new(o.bot_wins));
        // Carried from level to level of a campaign, as the client's `carried_rankings`.
        let mut rankings = Vec::new();
        let mut pause_tested = false;
        loop {
            let exit = menu::run(
                &mut menus,
                o.menu_demo.then_some(o.menu_click),
                o.menu_headless,
                o.seconds,
                &o.shot,
                o.sound,
            )?;
            let mut level = o.clone();
            if pause_tested {
                level.pause_at = None;
                level.save_at = None;
            }
            let mut net_start = None;
            let level = match exit {
                menu::Exit::Play {
                    mesh,
                    difficulty,
                    start,
                    veterans,
                    reset_rankings,
                } => {
                    println!(
                        "menu: level {mesh}, difficulty {difficulty}, {} veterans",
                        veterans.len()
                    );
                    if reset_rankings {
                        rankings.clear();
                    }
                    // The dialogs keep every picture they decode; without this each level's
                    // briefing and debriefing art stayed for good (5-12 MB a level).
                    menus.front.forget_art();
                    level.play = Some(mesh.to_string());
                    level.difficulty = difficulty;
                    level.carried = m2replay::Carried {
                        start,
                        veterans,
                        rankings: rankings.clone(),
                    };
                    level
                }
                menu::Exit::Net(start) => {
                    println!("menu: the network game starts");
                    menus.front.forget_art();
                    net_start = Some(*start);
                    level
                }
                menu::Exit::Restore(save) => {
                    println!("menu: saved game {}", save.display());
                    menus.front.forget_art();
                    level.restore = Some(save.to_string_lossy().into_owned());
                    level
                }
                menu::Exit::Film(film) => {
                    println!("menu: film {}", film.display());
                    level.film = film.to_string_lossy().into_owned();
                    if matches!(run(level, None, None)?, Outcome::Quit) && o.seconds.is_some() {
                        return Ok(());
                    }
                    continue;
                }
                menu::Exit::Quit => return Ok(()),
            };
            let network = net_start.is_some();
            let end = run(level, Some(&mut menus), net_start)?;
            trace("level freed");
            if network {
                // The network game's postgame (its standings), whatever ended it.
                let report = match end {
                    Outcome::Ended(end) => end.report,
                    Outcome::Quit if o.seconds.is_some() => return Ok(()),
                    _ => mandrake_session::PostgameReport::default(),
                };
                menus.net_game_over(report);
                continue;
            }
            match end {
                Outcome::Ended(end) => {
                    let end = *end;
                    rankings = end.rankings;
                    menus.level_over(end.report, end.veterans);
                }
                // Quit Mission or Restart Level: the session already moved on. The pause and
                // save tests run once.
                Outcome::Dropped => pause_tested = true,
                Outcome::Quit => return Ok(()),
            }
        }
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("m2view: {e}");
            ExitCode::FAILURE
        }
    }
}
