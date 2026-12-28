//! The game's own menus on the V4 (`--menu`): the session's screen flow (`mandrake-session`)
//! with the original dialogs (`mandrake-dialogs`), as the client's `app/shell_menu.rs` runs them,
//! drawn by copying the dialogs' 640x480 picture to the screen. The menus end when the session
//! asks for a level to be loaded, or for the program to quit.
//!
//! The menus' music, narration and ambient loops play on an Arne voice (the client's
//! `MenuSound`, from `mandrake-hud`); cutscenes play as `--cutscene` does (`cutscene.rs`). During
//! a level the same session's dialogs (the pause menu, the mission objectives) are drawn over the
//! game (`Menus::overlay_frame`, `Menus::draw_overlay`).
//!
//! Multiplayer (TCP/IP, Join by Address): the menus hold the game's connection (a shared
//! `NetLoop`), feed its events to the session's lobby and carry out the lobby's requests with the
//! shared dispatcher (`mandrake_session::net_game::dispatch_menu_request`), as the client's
//! `shell_net.rs` does. When the host starts the game the connection goes to the level
//! (`Exit::Net`), which plays it (`net.rs`) and hands its end back (`Menus::net_game_over`) with
//! the connection (`Menus::net_resume`), so the host's Restart in the postgame leads back to the
//! lobby. The menus can also host (`Host Game`).

use std::path::Path;
use std::time::{Duration, Instant};

use m2soft::fast::Frame16;
use mandrake_common::FourCC;
use mandrake_dialogs::{EngineDialogs, InterfacePicture};
use mandrake_hud::menu_sound::MenuSound;
use mandrake_session::{
    Action, Catalog, FrameInput, FrontEnd, GameEvent, Progress, Request, Screen, Session, UiEvent,
    UiKey,
};
use mandrake_tag::TagLookup;
use mandrake_tag::mesh_links::CampaignTags;

use mandrake_session::net::{NetEvent, NetRequest, NetSettings, Networking, Plugin};
use mandrake_session::net_game::NetLoop;

use crate::arne::ArneDevice;
use crate::cutscene;
use crate::input::{BUTTON_DOWN, BUTTON_UP, Event, KEY_DOWN, KEY_UP, MOVED};
use crate::screen::Screen as Display;
use crate::trace;
use mandrake_session::LevelStart;
use mandrake_session::films;
use mandrake_sim::players::SoloStart;

/// What the menus ended with.
pub enum Exit {
    Play {
        mesh: FourCC,
        difficulty: i16,
        start: mandrake_sim::players::SoloStart,
        veterans: Vec<mandrake_rec::header::MonsterInitializer>,
        reset_rankings: bool,
    },
    /// A film chosen from the Replay list.
    Film(std::path::PathBuf),
    /// A saved game to restore (Open Saved Game, Revert to Last Save).
    Restore(std::path::PathBuf),
    /// A network game its host started from the lobby.
    Net(Box<crate::net::NetStart>),
    Quit,
}

const SIZE: (u32, u32) = (640, 480);

/// The dialogs' keys for Amiga raw key codes.
fn ui_key(code: u8) -> Option<UiKey> {
    Some(match code {
        0x44 | 0x43 => UiKey::Return,
        0x45 => UiKey::Escape,
        0x40 => UiKey::Space,
        0x42 => UiKey::Tab,
        0x41 => UiKey::Backspace,
        0x46 => UiKey::Delete,
        0x4c => UiKey::Up,
        0x4d => UiKey::Down,
        0x4e => UiKey::Right,
        0x4f => UiKey::Left,
        _ => UiKey::Char(char_of(code, false)?.to_ascii_lowercase()),
    })
}

/// The character a key types (US layout).
pub(crate) fn char_of(code: u8, shift: bool) -> Option<char> {
    const ROWS: [(u8, &str, &str); 4] = [
        (0x00, "`1234567890-=\\", "~!@#$%^&*()_+|"),
        (0x10, "qwertyuiop[]", "QWERTYUIOP{}"),
        (0x20, "asdfghjkl;'", "ASDFGHJKL:\""),
        (0x31, "zxcvbnm,./", "ZXCVBNM<>?"),
    ];
    if code == 0x40 {
        return Some(' ');
    }
    ROWS.iter().find_map(|&(first, plain, shifted)| {
        let i = usize::from(code.checked_sub(first)?);
        (if shift { shifted } else { plain }).chars().nth(i)
    })
}

struct Keys {
    shift: bool,
    ctrl: bool,
    alt: bool,
}

impl Keys {
    fn event(&mut self, e: &Event, out: &mut Vec<UiEvent>) {
        match e.kind {
            MOVED => out.push(UiEvent::PointerMoved {
                x: i32::from(e.x),
                y: i32::from(e.y),
            }),
            BUTTON_DOWN | BUTTON_UP if e.code == 0 => out.push(UiEvent::Button {
                left: true,
                pressed: e.kind == BUTTON_DOWN,
            }),
            KEY_DOWN | KEY_UP => {
                let down = e.kind == KEY_DOWN;
                match e.code {
                    0x60 | 0x61 => self.shift = down,
                    0x63 => self.ctrl = down,
                    0x64 | 0x65 => self.alt = down,
                    _ => {}
                }
                if let Some(key) = ui_key(e.code) {
                    out.push(UiEvent::Key {
                        key,
                        pressed: down,
                        repeat: false,
                        shift: self.shift,
                        alt: self.alt,
                    });
                }
                if down
                    && !self.alt
                    && let Some(c) = char_of(e.code, self.shift)
                {
                    out.push(UiEvent::Text(c));
                }
            }
            _ => {}
        }
    }
}

/// The dialogs' tags and the campaign catalog, as the client builds them.
fn dialogs(data: &Path, seed: u32) -> Result<(EngineDialogs, Catalog, CampaignTags), String> {
    let files = mandrake_tag::tag_files::dialog_tag_files(data, None);
    if !files.complete() {
        return Err(format!(
            "menus: the tags of {} are incomplete",
            data.display()
        ));
    }
    let mut res = mandrake_dialogs::resources::Resources::new(TagLookup::open(&files));
    res.set_random_seed(seed);
    let tags = CampaignTags::open(data);
    let catalog = Catalog::from_tags(&tags);
    Ok((EngineDialogs::with_resources(res), catalog, tags))
}

/// Copies the menu canvas (0x00RRGGBB) into the frame as RGB565, centred.
fn show_canvas(canvas: &mandrake_tag::font::Bitmap32, frame: &mut Frame16) {
    let (fw, fh) = (frame.width as usize, frame.screen_height() as usize);
    let (cw, ch) = (canvas.width.max(0) as usize, canvas.height.max(0) as usize);
    let (ox, oy) = (fw.saturating_sub(cw) / 2, fh.saturating_sub(ch) / 2);
    let px = frame.screen_pixels_mut();
    px.fill(0);
    for y in 0..ch.min(fh) {
        let src = &canvas.pixels[y * cw..y * cw + cw.min(fw)];
        let dst = &mut px[(y + oy) * fw + ox..(y + oy) * fw + ox + src.len()];
        for (d, &s) in dst.iter_mut().zip(src) {
            *d = ((s >> 8) & 0xf800 | (s >> 5) & 0x07e0 | (s >> 3) & 0x001f) as u16;
        }
    }
}

/// Runs the menus until a level is chosen or the player quits (Esc in a dialog is the dialog's;
/// F10 or `RAM:m2quit` quits); `shot` gets the last picture on quitting. `demo`: click New Game,
/// then press Return every two seconds (each screen's default button), for testing without a
/// keyboard.
/// What lives across levels: the dialogs, the session (the campaign's place) and the tags the film
/// and save lists read.
/// `--bot` in the menus: a new game on the easiest difficulty, then on from level to level.
#[derive(Default)]
pub struct BotRun {
    started: bool,
    /// The New Game list that had the keyboard did not change the difficulty: Tab to the next.
    difficulty: Option<i16>,
    /// The postgame page on the screen has been counted.
    counted: bool,
    losses: u32,
    wins: u32,
    /// The campaign ends after this many wins (0: goes on).
    until: u32,
}

/// Losses of one level in a row before the bot ends its campaign.
const BOT_LOSSES: u32 = 8;

impl BotRun {
    pub fn new(until: u32) -> Self {
        Self {
            until,
            ..Self::default()
        }
    }

    /// The next thing to do on `screen`: a click, or a key. None: the campaign is over.
    fn step(&mut self, screen: &Screen, new_game: (i16, i16)) -> Option<BotStep> {
        match screen {
            Screen::MainMenu(_) if self.started => {
                println!("bot: back at the main menu after {} levels won", self.wins);
                return None;
            }
            Screen::MainMenu(_) => return Some(BotStep::Click(new_game)),
            Screen::NewGame(n) if n.difficulty > 0 => {
                let same = self.difficulty == Some(n.difficulty);
                self.difficulty = if same { None } else { Some(n.difficulty) };
                return Some(BotStep::Key(if same { UiKey::Tab } else { UiKey::Up }));
            }
            Screen::NewGame(_) => self.started = true,
            Screen::Postgame(p) if !self.counted => {
                self.counted = true;
                let end = p.report.end_tick;
                if p.exits.next {
                    self.wins += 1;
                    println!(
                        "bot: level {} WON at tick {end}, after {} losses",
                        self.wins, self.losses
                    );
                    self.losses = 0;
                    if self.wins == self.until {
                        return None;
                    }
                } else {
                    self.losses += 1;
                    println!(
                        "bot: level {} lost at tick {end}, loss {}",
                        self.wins + 1,
                        self.losses
                    );
                    if self.losses >= BOT_LOSSES {
                        return None;
                    }
                }
            }
            _ => {}
        }
        Some(BotStep::Key(UiKey::Return))
    }
}

enum BotStep {
    Click((i16, i16)),
    Key(UiKey),
}

pub struct Menus {
    pub front: EngineDialogs,
    session: Session,
    tags: CampaignTags,
    seed: u32,
    data: std::path::PathBuf,
    progress_file: Option<std::path::PathBuf>,
    /// Requests the session made during a level that the menus carry out (after Quit Mission or
    /// Restart Level: what the session does next).
    pending: Vec<Request>,
    /// The open dialogs' layers in RGB565 at their place on the screen, and the dialogs' revision
    /// they show (converted again only when it changes).
    overlay: (Option<u64>, Vec<OverlayLayer>),
    /// The network game in the lobby, and the last network game's report (for the postgame's
    /// standings).
    net: Option<NetLoop>,
    net_report: Option<mandrake_session::PostgameReport>,
    /// The level ran the end barrier: the session's MapOver is answered at once.
    net_end_done: bool,
    /// `--menu-net-join ADDR`: go through Multiplayer, TCP/IP and Join by Address to ADDR, then
    /// Ready in the lobby, for testing without a keyboard.
    pub net_demo: Option<String>,
    /// `--menu-net-host PORT`: host on PORT the same way, then press Start once another player is
    /// in and ready.
    pub net_demo_host: Option<u16>,
    /// The hosting demo's game length (Body Count), set through the Options screen.
    pub net_demo_minutes: Option<u16>,
    /// `--bot`: how its campaign goes.
    pub bot: Option<BotRun>,
    /// The network demo's games so far (it plays two, with the host's Restart between them).
    net_demo_games: u32,
}

/// The player for the multiplayer screens: the client's defaults (saved player settings are
/// not kept yet).
fn net_settings() -> NetSettings {
    NetSettings {
        name: mandrake_session::Text(b"Apollo V4".to_vec()),
        team: mandrake_session::Text(b"\xd5s Team".to_vec()),
        colors: [
            0x5998, 0x08f3, 0x2f4b, 0x0000, 0xc424, 0x8cb2, 0x1a27, 0x0000,
        ],
        ..NetSettings::default()
    }
}

/// What the session needs for Multiplayer: the player, the plugins in `data/plugins` and the
/// tags' foundation checksum, as the client's `net_available`.
fn networking(data: &Path) -> Networking {
    let names: Vec<String> = std::fs::read_dir(data.join("plugins"))
        .map(|d| {
            d.filter_map(Result::ok)
                .filter_map(|e| mandrake_tag::tag_files::plugin_name(&e.path()))
                .collect()
        })
        .unwrap_or_default();
    let plugins = mandrake_session::net::plugin_infos(data, &names)
        .into_iter()
        .map(|p| Plugin {
            checksum: p.checksum,
            name: mandrake_common::mac_roman::encode(&p.name),
            url: mandrake_common::mac_roman::encode(&p.url),
        })
        .collect();
    Networking {
        settings: net_settings(),
        plugins,
        foundation_checksum: mandrake_tag::tagset::foundation_checksum_with_metaserver(data, None)
            .ok()
            .flatten()
            .unwrap_or(0),
        allow_downloads: false,
        server: None,
    }
}

/// Host a game on `port` (LAN mode: peers join by address). Peers can't fetch plugins from the
/// V4 (that server needs threads).
fn net_host(
    port: u16,
    password: Vec<u8>,
    player: mandrake_net::player_data::PlayerData,
    description: mandrake_net::game_description::GameDescription,
) -> Result<NetLoop, String> {
    let options = mandrake_session::net::host_options(player, password, description);
    let clock = Instant::now();
    let endpoint = mandrake_net::endpoint::Endpoint::host(port, options, 0)
        .map_err(|e| format!("Couldn't host on port {port}: {e}"))?;
    println!("net: hosting on {:?}", endpoint.listen_addr());
    Ok(NetLoop::new(
        endpoint,
        Box::new(move || clock.elapsed()),
        "net",
    ))
}

/// Join by Address: the connection (blocking, up to the transport's connect timeout), or the
/// event the session shows when it fails.
fn net_join(
    address: &[u8],
    request: mandrake_net::player_data::JoinRequest,
) -> Result<NetLoop, NetEvent> {
    use std::net::{SocketAddr, ToSocketAddrs};
    let text = mandrake_session::net::normalize_join_address(
        &String::from_utf8_lossy(address),
        mandrake_session::net::DEFAULT_PORT,
    );
    let host = text
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.find(SocketAddr::is_ipv4))
        .ok_or(NetEvent::Unresolved)?;
    println!("net: joining {host}");
    let clock = Instant::now();
    let endpoint = mandrake_net::endpoint::Endpoint::join(host, request, 0).map_err(|e| {
        println!("net: joining {host}: {e}");
        NetEvent::Unreachable {
            error: e.raw_os_error().unwrap_or(-1),
        }
    })?;
    println!(
        "net: connected to {host} in {} ms",
        clock.elapsed().as_millis()
    );
    Ok(NetLoop::new(
        endpoint,
        Box::new(move || clock.elapsed()),
        "net",
    ))
}

struct OverlayLayer {
    x: usize,
    y: usize,
    width: usize,
    pixels: Vec<u16>,
}

/// The session's dialogs over a level (`Screen::Playing` with an overlay): the pause menu and what
/// it opens, as the client's `ClientApp::render_frame` draws its `front_end`.
pub struct InGame {
    keys: Keys,
    events: Vec<UiEvent>,
    start: Instant,
}

/// What the dialogs over a level asked of it.
#[derive(Default)]
pub struct InGameAsk {
    /// Stop or restart the sim (`Request::SetPaused`).
    pub paused: Option<bool>,
    /// Leave the level (Quit Mission, Restart Level): the menus take over.
    pub dropped: bool,
    /// The save prompt wants a snapshot of the game (`Request::TakeSnapshot`): hand it to
    /// [`Menus::snapshot_taken`].
    pub snapshot: bool,
    /// Save the game under this name (Save Game, Quicksave, Autosave), then call
    /// [`Menus::save_game`].
    pub save: Option<Vec<u8>>,
    /// The console line once that save is written (Quicksave, Autosave), as the client's.
    pub save_line: Option<&'static str>,
}

impl Menus {
    pub fn open(data: &Path, progress_file: Option<&Path>) -> Result<Self, String> {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.subsec_nanos());
        let t0 = Instant::now();
        trace("menu: dialog tags");
        let (front, catalog, tags) = dialogs(data, seed)?;
        trace("menu: session");
        let progress = read_progress(data, progress_file);
        let mut session = Session::new(catalog, progress);
        trace("menu: networking");
        session.game_event(GameEvent::Net(NetEvent::Available(Box::new(networking(
            data,
        )))));
        println!("menus loaded in {} ms", t0.elapsed().as_millis());
        Ok(Self {
            front,
            session,
            tags,
            seed,
            data: data.to_path_buf(),
            progress_file: progress_file.map(Path::to_path_buf),
            pending: Vec::new(),
            overlay: (None, Vec::new()),
            net: None,
            net_report: None,
            net_end_done: false,
            net_demo: None,
            net_demo_host: None,
            net_demo_minutes: None,
            net_demo_games: 0,
            bot: None,
        })
    }

    pub fn in_game(&self) -> InGame {
        InGame {
            keys: Keys {
                shift: false,
                ctrl: false,
                alt: false,
            },
            events: Vec::new(),
            start: Instant::now(),
        }
    }

    /// Whether a dialog is open over the level.
    pub fn overlay_open(&self) -> bool {
        matches!(self.session.screen(), Screen::Playing { overlay: Some(_) })
    }

    /// Whether the open dialog is the hints (the status bar's Help button follows it).
    pub fn hints_open(&self) -> bool {
        matches!(
            self.session.screen(),
            Screen::Playing {
                overlay: Some(mandrake_session::Overlay::Hints(_))
            }
        )
    }

    /// A frame of the "Restoring" dialog while a saved game replays: the session's progress for
    /// the sim's `tick` (the client's `GameEvent::Restoring`), drawn over black.
    pub fn restoring_frame(&mut self, tick: u32, frame: &mut Frame16) {
        self.session
            .game_event(GameEvent::Restoring { ticks: tick });
        let screen = self.session.screen();
        let input = FrameInput {
            now_ms: 0,
            size: SIZE,
            events: &[],
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        };
        let _ = self.front.frame(&screen, &input);
        frame.clear();
        if let InterfacePicture::Menu(m) = self.front.picture(SIZE) {
            show_canvas(m.canvas, frame);
        }
    }

    /// The saved game is restored: the session hands the game to the player.
    pub fn restored(&mut self) {
        self.session.game_event(GameEvent::Loaded);
    }

    /// Esc during play: the pause menu (the client's `DialogAsk::Pause`).
    pub fn open_pause(&mut self) -> InGameAsk {
        self.session.act(Action::OpenPause);
        self.in_game_requests()
    }

    /// The hints dialog (the status bar's Help button), told how far the mission has advanced,
    /// as the client's `DialogAsk::Hints`.
    pub fn open_hints(&mut self, advances: u32) -> InGameAsk {
        self.session
            .game_event(GameEvent::MissionAdvanced(advances));
        self.session.act(Action::OpenHints);
        self.in_game_requests()
    }

    /// Quicksave (`Action::Quicksave`), as the client's quicksave key.
    pub fn quicksave(&mut self) -> InGameAsk {
        self.session.act(Action::Quicksave);
        self.in_game_requests()
    }

    /// A frame with no dialog open: what the session asked meanwhile (the autosave at a level's
    /// start).
    pub fn idle(&mut self) -> InGameAsk {
        self.in_game_requests()
    }

    /// The snapshot the save prompt asked for.
    pub fn snapshot_taken(&mut self, snapshot: mandrake_rec::saved_game::Snapshot) {
        self.session.game_event(GameEvent::Snapshot(snapshot));
    }

    /// Writes a saved game into the game's `saved games` folder (the client's `save_game`);
    /// `data` is `None` when the game can't be saved. Returns whether it was written.
    pub fn save_game(&mut self, name: &[u8], data: Option<Vec<u8>>) -> bool {
        let shown = String::from_utf8_lossy(name).into_owned();
        let written = match data {
            Some(data) => mandrake_session::saves::write_save(&self.data, name, &data)
                .map_err(|e| e.to_string()),
            None => Err("this game isn't recorded".to_owned()),
        };
        let saved = match written {
            Ok(path) => {
                println!("menu: saved {}", path.display());
                let zone = mandrake_session::saves::LocalZone::system();
                mandrake_session::saves::read_save(&path, &films::FilmTags::new(&self.tags), &zone)
            }
            Err(e) => {
                println!("menu: {shown} wasn't saved: {e}");
                None
            }
        };
        let ok = saved.is_some();
        self.session.game_event(GameEvent::GameSaved(saved));
        ok
    }

    /// One frame of the dialogs over the level; `input` is the frame's keys and pointer, all
    /// theirs while one is open.
    pub fn overlay_frame(&mut self, ig: &mut InGame, input: &[Event]) -> InGameAsk {
        ig.events.clear();
        for e in input {
            ig.keys.event(e, &mut ig.events);
        }
        let screen = self.session.screen();
        let frame_input = FrameInput {
            now_ms: ig.start.elapsed().as_millis() as u64,
            size: SIZE,
            events: &ig.events,
            sound_busy: false,
            shift_held: ig.keys.shift,
            ctrl_held: ig.keys.ctrl,
        };
        let out = self.front.frame(&screen, &frame_input);
        for action in out.actions {
            println!("menu: {action:?}");
            self.session.act(action);
        }
        self.in_game_requests()
    }

    fn in_game_requests(&mut self) -> InGameAsk {
        let mut ask = InGameAsk::default();
        for request in self.session.take_requests() {
            if ask.dropped {
                // What the session does after the level: the menus' business.
                self.pending.push(request);
                continue;
            }
            match request {
                Request::SetPaused(p) => ask.paused = Some(p),
                Request::DropGame => ask.dropped = true,
                Request::ListSaves => list_saves(&mut self.session, &self.data, &self.tags),
                Request::ListFilms => list_films(&mut self.session, &self.data, &self.tags),
                Request::TakeSnapshot => ask.snapshot = true,
                Request::SaveGame { name } => ask.save = Some(name.0),
                Request::Quicksave => {
                    let folder = mandrake_session::saves::list_folder(&self.data, &self.tags);
                    ask.save = Some(mandrake_session::saves::quicksave_name(&folder));
                    ask.save_line = Some("Quicksave created.");
                }
                Request::Autosave => {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs() as i64);
                    let zone = mandrake_session::saves::LocalZone::system();
                    ask.save = Some(mandrake_session::saves::autosave_name(now, &zone));
                    ask.save_line = Some("Autosave created.");
                }
                // The level is already running; a network level tells the host itself.
                Request::BeginPlay | Request::Net(NetRequest::Loaded) => {}
                other => println!("menu: {other:?} during play not handled yet"),
            }
        }
        ask
    }

    /// Draws the open dialogs over `frame` (each layer at its place, scaled to its size there).
    /// Returns whether anything was drawn.
    pub fn draw_overlay(&mut self, frame: &mut Frame16) -> bool {
        let (fw, fh) = (frame.width as i32, frame.screen_height() as i32);
        let InterfacePicture::Layers { layers, revision } = self.front.picture(SIZE) else {
            return false;
        };
        if self.overlay.0 != Some(revision) {
            self.overlay.0 = Some(revision);
            self.overlay.1.clear();
            for layer in &layers {
                let (bw, bh) = (layer.bitmap.width, layer.bitmap.height);
                let [x, y, w, h] = layer.dst;
                let (x0, x1) = (x.max(0), (x + w).min(fw));
                let (y0, y1) = (y.max(0), (y + h).min(fh));
                if bw <= 0 || bh <= 0 || x0 >= x1 || y0 >= y1 {
                    continue;
                }
                let mut pixels = Vec::with_capacity(((x1 - x0) * (y1 - y0)) as usize);
                for dy in y0..y1 {
                    let sy = ((dy - y) * bh / h) as usize;
                    let src = &layer.bitmap.pixels[sy * bw as usize..(sy + 1) * bw as usize];
                    pixels.extend((x0..x1).map(|dx| {
                        let s = src[((dx - x) * bw / w) as usize];
                        ((s >> 8) & 0xf800 | (s >> 5) & 0x07e0 | (s >> 3) & 0x001f) as u16
                    }));
                }
                self.overlay.1.push(OverlayLayer {
                    x: x0 as usize,
                    y: y0 as usize,
                    width: (x1 - x0) as usize,
                    pixels,
                });
            }
        }
        let fw = fw as usize;
        let px = frame.screen_pixels_mut();
        for l in &self.overlay.1 {
            for (row, src) in l.pixels.chunks_exact(l.width).enumerate() {
                let at = (l.y + row) * fw + l.x;
                px[at..at + l.width].copy_from_slice(src);
            }
        }
        !self.overlay.1.is_empty()
    }

    /// A network game the menus started is over (its end barrier run by the level): the session
    /// moves on to the postgame, whose standings are `end`'s report.
    pub fn net_game_over(&mut self, report: mandrake_session::PostgameReport) {
        self.net_report = Some(report.clone());
        self.net_end_done = true;
        self.session.game_event(GameEvent::MapOver {
            report,
            veterans: Vec::new(),
        });
    }

    /// The level kept the connection after its game: the postgame polls it, and the host's
    /// Restart goes back to the lobby over it.
    pub(crate) fn net_resume(&mut self, core: NetLoop) {
        self.net = Some(core);
    }

    /// The level the menus started is over: the session moves on to its debriefing.
    pub fn level_over(
        &mut self,
        report: mandrake_session::PostgameReport,
        veterans: Vec<mandrake_rec::header::MonsterInitializer>,
    ) {
        self.session
            .game_event(GameEvent::MapOver { report, veterans });
    }
}

pub fn run(
    menus: &mut Menus,
    // `--menu-demo`: where the first click goes (then Return every 2 s).
    demo: Option<(i16, i16)>,
    headless: bool,
    seconds: Option<f32>,
    shot: &str,
    sound_on: bool,
) -> Result<Exit, String> {
    let seed = menus.seed;
    let data: &Path = &menus.data;
    let progress_file = menus.progress_file.as_deref();
    let front = &mut menus.front;
    let session = &mut menus.session;
    let net = &mut menus.net;
    let net_report = &mut menus.net_report;
    let net_end_done = &mut menus.net_end_done;
    let net_demo = menus.net_demo.clone();
    let net_demo_host = menus.net_demo_host;
    // The game length is set once, before the first game.
    let mut net_demo_minutes = menus.net_demo_minutes.take();
    let net_demo_games = &mut menus.net_demo_games;
    let bot = &mut menus.bot;
    if let Some(b) = bot.as_mut() {
        b.counted = false;
    }
    let mut net_demo_lobby: Option<Instant> = None;
    // The screen the demo was on last, so each lobby and postgame gets its own wait.
    let mut net_demo_on = 0u8;
    let tags = &menus.tags;
    let arne = (sound_on && !headless).then(ArneDevice::new);
    let mut sound = MenuSound::new(arne.clone(), data.to_path_buf(), None, seed);

    let mut frames: [Frame16; 3] = [0; 3].map(|_| Frame16::new(SIZE.0, SIZE.1));
    // `--menu-headless`: no screen (the emulator has none), for finding where the menus stop.
    let mut display = if headless {
        None
    } else {
        Some(Display::open(&frames[2])?)
    };
    if let Some(d) = &mut display {
        d.show_pointer();
    }
    trace("menu: screen open");
    let start = Instant::now();
    let mut keys = Keys {
        shift: false,
        ctrl: false,
        alt: false,
    };
    let mut events = Vec::new();
    let mut shown: Option<u64> = None;
    let mut back = 0;
    let mut next_demo = 2.0f32;
    let mut on_menu = false;
    let exit = loop {
        // Entering the main menu: the films, the saved games and whether the intro is there (as
        // the client's `after_session`).
        let at_menu = matches!(session.screen(), Screen::MainMenu(_));
        if at_menu && !on_menu {
            list_films(session, data, tags);
            list_saves(session, data, tags);
            let intro = cutscene::path(data, mandrake_session::INTRO_CUTSCENE).is_some();
            session.game_event(GameEvent::IntroFound(intro));
        }
        on_menu = at_menu;
        let now = start.elapsed();
        if seconds.is_some_and(|s| now.as_secs_f32() >= s) {
            break Exit::Quit;
        }
        let poll = display.as_mut().map_or(0, Display::poll);
        if poll & 1 != 0 {
            break Exit::Quit;
        }
        events.clear();
        while let Some(e) = display.as_mut().and_then(Display::event) {
            keys.event(&e, &mut events);
        }
        if let Some(first_click) = demo.filter(|_| now.as_secs_f32() >= next_demo) {
            // First New Game (the main menu has no default button), then each screen's default.
            let step = match bot.as_mut() {
                Some(b) => match b.step(&session.screen(), first_click) {
                    Some(step) => step,
                    None => break Exit::Quit,
                },
                None if next_demo == 2.0 => BotStep::Click(first_click),
                None => BotStep::Key(UiKey::Return),
            };
            if let BotStep::Click((x, y)) = step {
                events.push(UiEvent::PointerMoved {
                    x: x.into(),
                    y: y.into(),
                });
                events.push(UiEvent::Button {
                    left: true,
                    pressed: true,
                });
                events.push(UiEvent::Button {
                    left: true,
                    pressed: false,
                });
            } else if let BotStep::Key(key) = step {
                for pressed in [true, false] {
                    events.push(UiEvent::Key {
                        key,
                        pressed,
                        repeat: false,
                        shift: false,
                        alt: false,
                    });
                }
            }
            next_demo += 2.0;
        }
        let now_ms = now.as_millis() as u64;
        sound.update(now_ms);
        let screen = session.screen();
        match &screen {
            Screen::Briefing(b) => sound.set_plugins(&b.art_plugins),
            Screen::Postgame(p) => sound.set_plugins(&p.art_plugins),
            _ => {}
        }
        if !matches!(screen, Screen::Postgame(_)) {
            sound.end_ambient();
        }
        let input = FrameInput {
            now_ms,
            size: SIZE,
            events: &events,
            sound_busy: sound.busy(),
            shift_held: keys.shift,
            ctrl_held: keys.ctrl,
        };
        let screen = session.screen();
        trace("menu: frame");
        let out = front.frame(&screen, &input);
        let unbuilt = matches!(screen, Screen::CampaignEnd(_)) && out.actions.is_empty();
        for cue in out.sounds {
            let t = Instant::now();
            sound.cue(cue, now_ms);
            let ms = t.elapsed().as_millis();
            if ms > 100 {
                println!("menu: sound {cue:?} took {ms} ms (the menu waits meanwhile)");
            }
        }
        for action in out.actions {
            println!("menu: {action:?}");
            session.act(action);
        }
        if unbuilt {
            session.act(Action::NarrationDone);
        }
        // `--menu-net-join`: one step of the way to the lobby a frame, then Ready after 2 s there.
        if net_demo.is_some() || net_demo_host.is_some() {
            use mandrake_session::net::NetScreen;
            let on = match session.screen() {
                Screen::Net(NetScreen::Lobby(_)) => 1,
                Screen::Net(NetScreen::Postgame(..)) => 2,
                _ => 0,
            };
            if on != net_demo_on {
                net_demo_on = on;
                net_demo_lobby = None;
            }
            let step = match session.screen() {
                Screen::MainMenu(_) => Some(Action::Multiplayer),
                Screen::Net(NetScreen::Player(_)) => Some(Action::ChooseOther),
                Screen::Net(NetScreen::Protocol(_)) => Some(Action::Ok),
                Screen::Net(NetScreen::HostOrJoin(_)) => Some(match (&net_demo, net_demo_host) {
                    (_, Some(port)) => Action::HostGame {
                        name: mandrake_session::Text(b"Apollo V4 game".to_vec()),
                        password: mandrake_session::Text::default(),
                        port,
                    },
                    (address, None) => Action::JoinByAddress {
                        address: mandrake_session::Text(
                            address.as_deref().unwrap_or_default().as_bytes().to_vec(),
                        ),
                        password: mandrake_session::Text::default(),
                    },
                }),
                // Hosting with a game length: the Options screen first, Body Count for that long.
                Screen::Net(NetScreen::Lobby(l)) if l.lobby.host && net_demo_minutes.is_some() => {
                    Some(Action::OpenOptions)
                }
                Screen::Net(NetScreen::GameOptions(g)) => match net_demo_minutes.take() {
                    Some(minutes) => {
                        let mut d = g.description.clone();
                        d.parameters.game_type = 0;
                        d.parameters.time_limit = i32::from(minutes) * 1800;
                        Some(Action::SetGameOptions(Box::new(d)))
                    }
                    None => Some(Action::Ok),
                },
                // Hosting: Start once someone else is in and every joiner is ready.
                Screen::Net(NetScreen::Lobby(l)) if l.lobby.host => {
                    let others = l.lobby.players.len() > 1;
                    let at = *net_demo_lobby.get_or_insert_with(Instant::now);
                    (others
                        && mandrake_session::net::may_start(l.lobby)
                        && at.elapsed() >= Duration::from_secs(3))
                    .then(|| {
                        net_demo_lobby = Some(Instant::now() + Duration::from_secs(3600));
                        let lobby_shot = format!("{shot}.lobby.ppm");
                        let _ = std::fs::write(&lobby_shot, frames[back].ppm());
                        println!("menu: the lobby's picture is in {lobby_shot}");
                        Action::StartNetGame
                    })
                }
                Screen::Net(NetScreen::Lobby(_)) => {
                    let at = *net_demo_lobby.get_or_insert_with(Instant::now);
                    (at.elapsed() >= Duration::from_secs(3)).then(|| {
                        net_demo_lobby = Some(Instant::now() + Duration::from_secs(3600));
                        // The lobby as it looked, for checking it without a screen.
                        let lobby_shot = format!("{shot}.lobby.ppm");
                        let _ = std::fs::write(&lobby_shot, frames[back].ppm());
                        println!("menu: the lobby's picture is in {lobby_shot}");
                        Action::SetReady(true)
                    })
                }
                // After a game: the postgame's picture; after the first, the host's Restart (back
                // to the lobby for a second game), after the second the test is over.
                Screen::Net(NetScreen::Postgame(..)) => {
                    let at = *net_demo_lobby.get_or_insert_with(Instant::now);
                    let mut restart = false;
                    if at.elapsed() >= Duration::from_secs(3) {
                        net_demo_lobby = Some(Instant::now() + Duration::from_secs(3600));
                        *net_demo_games += 1;
                        let post_shot = match *net_demo_games {
                            1 => format!("{shot}.postgame.ppm"),
                            n => format!("{shot}.postgame{n}.ppm"),
                        };
                        let _ = std::fs::write(&post_shot, frames[back].ppm());
                        println!("menu: the postgame's picture is in {post_shot}");
                        if *net_demo_games >= 2 {
                            break Exit::Quit;
                        }
                        restart = net_demo_host.is_some();
                    }
                    restart.then_some(Action::RestartNetGame)
                }
                // The connection failed or was lost (the other side's test may have ended first):
                // the test is over, rather than joining again and again.
                Screen::Net(NetScreen::JoinFailed(_)) => {
                    println!("menu: net demo: the game is gone; the test ends");
                    break Exit::Quit;
                }
                _ => None,
            };
            if let Some(a) = step {
                println!("menu: net demo: {a:?}");
                session.act(a);
            }
        }
        // The lobby's connection: its events to the session.
        if let Some(core) = net.as_mut() {
            let (_, events) = core.poll_events(None, |_| {});
            core.end_poll(None);
            for e in &events {
                if let Some(n) = NetEvent::from_endpoint(e) {
                    session.game_event(GameEvent::Net(n));
                }
            }
        }
        let mut chosen = None;
        let mut requests = std::mem::take(&mut menus.pending);
        requests.extend(session.take_requests());
        for request in requests {
            match request {
                Request::LoadGame(game) if game.net.is_some() => {
                    let start = game.net.expect("checked");
                    match net.take() {
                        Some(core) => {
                            // The level answers the pre-game barrier itself; the session plays.
                            session.game_event(GameEvent::Loaded);
                            session.game_event(GameEvent::Net(NetEvent::AllSynced));
                            chosen = Some(Exit::Net(Box::new(crate::net::NetStart {
                                core,
                                game: start.new_game_data,
                                host: start.host,
                            })));
                        }
                        None => session.game_event(GameEvent::Net(NetEvent::HostLost)),
                    }
                }
                Request::SaveNetPlayer(_) => {}
                // The lobby's map name, description and preview, from the tags.
                Request::DescribeNetGame(mut game) => {
                    films::FilmTags::new(tags).look_up(&mut game);
                    session.game_event(GameEvent::Net(NetEvent::GameDescribed(game)));
                }
                Request::Net(NetRequest::Join { address, request }) => {
                    match net_join(&address.0, *request) {
                        Ok(core) => *net = Some(core),
                        Err(e) => session.game_event(GameEvent::Net(e)),
                    }
                }
                Request::Net(NetRequest::Host {
                    port,
                    password,
                    player,
                    description,
                }) => match net_host(port, password.0, *player, *description) {
                    Ok(core) => {
                        *net = Some(core);
                        session.game_event(GameEvent::Net(NetEvent::Listening));
                    }
                    Err(reason) => session.game_event(GameEvent::Net(NetEvent::HostFailed(
                        mandrake_session::Text(reason.into_bytes()),
                    ))),
                },
                Request::Net(NetRequest::Leave) => {
                    if let Some(core) = net.take() {
                        core.endpoint.leave();
                    }
                }
                // After a game the level has run the end barrier (and kept the connection, unless
                // the host was lost): the postgame follows at once.
                Request::Net(NetRequest::MapOver) if *net_end_done || net.is_none() => {
                    *net_end_done = false;
                    session.game_event(GameEvent::Net(NetEvent::AllSynced));
                }
                Request::Net(NetRequest::Standings) => {
                    if let Some(report) = net_report.clone() {
                        session.game_event(GameEvent::Net(NetEvent::Standings(Box::new(report))));
                    }
                }
                r @ (Request::Net(_) | Request::NetChatTo(..)) => match net.as_mut() {
                    Some(core) => mandrake_session::net_game::dispatch_menu_request(
                        core,
                        r,
                        false,
                        "net",
                        mandrake_session::net_game::machine_ticks(
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default(),
                        ),
                    ),
                    None => println!("menu: {r:?} with no network game"),
                },
                Request::LoadGame(game) => {
                    chosen = Some(match game.film {
                        Some(film) if !game.restore => Exit::Film(film),
                        // The game shows the session's progress dialog while it replays the save
                        // (`Menus::restoring_frame`), then hands over (`Menus::restored`).
                        Some(film) => Exit::Restore(film),
                        None => {
                            // The level is loaded once the menus hand over (the client sends
                            // this when its map has loaded).
                            session.game_event(GameEvent::Loaded);
                            Exit::Play {
                                mesh: game.mesh,
                                difficulty: game.difficulty,
                                start: match game.start {
                                    LevelStart::NewGame => SoloStart::NewGame,
                                    LevelStart::ChangeMap => SoloStart::Map { restart: false },
                                    LevelStart::Restart => SoloStart::Map { restart: true },
                                },
                                veterans: game.veterans,
                                reset_rankings: game.reset_rankings,
                            }
                        }
                    });
                }
                Request::ListFilms => list_films(session, data, tags),
                Request::ListSaves => list_saves(session, data, tags),
                Request::DeleteFilm { file_name } => {
                    if let Err(e) = films::delete_film(data, &file_name) {
                        println!("menu: film not deleted: {e}");
                    }
                }
                Request::DeleteSave { file_name } => {
                    if let Err(e) = mandrake_session::saves::delete_save(data, &file_name) {
                        println!("menu: saved game not deleted: {e}");
                    }
                }
                Request::RenameFilm { file_name, name } => {
                    let now = films::rename_film(data, &file_name, &name.0).unwrap_or_else(|e| {
                        println!("menu: film not renamed: {e}");
                        file_name.clone()
                    });
                    session.game_event(GameEvent::FilmRenamed(now));
                }
                Request::PlayCutscene { name } => {
                    sound.stop();
                    match cutscene::play(
                        data,
                        &name,
                        display.as_mut(),
                        &mut frames,
                        &mut back,
                        arne.as_ref(),
                    ) {
                        Ok(Some(p)) => println!(
                            "menu: cutscene {name}: {} frames, {} shown{}",
                            p.frames,
                            p.shown,
                            if p.skipped { " (skipped)" } else { "" }
                        ),
                        Ok(None) => println!("menu: cutscene {name}: no film"),
                        Err(e) => println!("menu: cutscene {name}: {e}"),
                    }
                    shown = None;
                    session.game_event(GameEvent::CutsceneOver);
                }
                Request::Exit => chosen = Some(Exit::Quit),
                Request::SaveProgress(p) => match progress_file {
                    Some(file) => match write_progress(file, &p.to_text()) {
                        Ok(()) => println!("menu: progress saved to {}", file.display()),
                        Err(e) => println!("menu: progress not saved: {}: {e}", file.display()),
                    },
                    None => println!("menu: progress not saved (no --progress, --cache off)"),
                },
                // The level's own hand-over (it starts when m2view runs it, and has already been
                // dropped by the time the menus run again).
                Request::BeginPlay | Request::SetPaused(_) | Request::DropGame => {}
                other => println!("menu: {other:?} not handled"),
            }
        }
        if let Some(exit) = chosen {
            break exit;
        }
        if let InterfacePicture::Menu(m) = front.picture(SIZE)
            && shown != Some(m.revision)
        {
            shown = Some(m.revision);
            back = (back + 1) % 3;
            trace("menu: picture");
            show_canvas(m.canvas, &mut frames[back]);
            if let Some(d) = &mut display {
                d.present(&frames[back]);
            }
        }
        if poll & 2 != 0 {
            let _ = std::fs::write(shot, frames[back].ppm());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    sound.stop();
    if let Some(a) = &arne {
        println!(
            "menu sounds started: {} (Arne channels {:?})",
            a.started(),
            a.hardware_channels()
        );
    }
    drop(sound);
    drop(arne);
    drop(display);
    if matches!(exit, Exit::Quit) {
        std::fs::write(shot, frames[back].ppm()).map_err(|e| format!("{shot}: {e}"))?;
    }
    Ok(exit)
}

/// The player's progress: our own file, else the original game's `preferences/game 2` (read only),
/// else a fresh start. A file that cannot be read starts fresh (and is overwritten on the next save).
fn read_progress(data: &Path, file: Option<&Path>) -> Progress {
    let read = match file.map(std::fs::read_to_string) {
        Some(Ok(text)) => Progress::from_text(&text),
        _ => match std::fs::read(data.join("preferences").join("game 2")) {
            Ok(bytes) => Progress::import_game2(&bytes),
            Err(_) => Ok(Progress::default()),
        },
    };
    read.unwrap_or_else(|e| {
        println!("menu: progress: {e}; starting fresh");
        Progress::default()
    })
}

/// Writes through a temporary file so a crash mid-write keeps the old progress.
fn write_progress(file: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("txt.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, file)
}

fn list_films(session: &mut Session, data: &Path, tags: &CampaignTags) {
    let folder = films::list_folder(data, tags);
    println!("menu: {} films", folder.films.len());
    session.game_event(GameEvent::FilmsListed(folder));
}

fn list_saves(session: &mut Session, data: &Path, tags: &CampaignTags) {
    let folder = mandrake_session::saves::list_folder(data, tags);
    println!("menu: {} saved games", folder.saves.len());
    session.game_event(GameEvent::SavesListed(folder));
}
