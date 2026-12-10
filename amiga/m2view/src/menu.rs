//! The game's own menus on the V4 (`--menu`): the session's screen flow (`mandrake-session`)
//! with the original dialogs (`mandrake-dialogs`), as the client's `app/shell_menu.rs` runs them,
//! drawn by copying the dialogs' 640x480 picture to the screen. The menus end when the session
//! asks for a level to be loaded, or for the program to quit.
//!
//! The menus' music, narration and ambient loops play on an Arne voice (the client's
//! `MenuSound`, from `mandrake-hud`); cutscenes play as `--cutscene` does (`cutscene.rs`). Not yet:
//! films, saved games and network games.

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
fn char_of(code: u8, shift: bool) -> Option<char> {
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
pub struct Menus {
    pub front: EngineDialogs,
    session: Session,
    tags: CampaignTags,
    seed: u32,
    data: std::path::PathBuf,
    progress_file: Option<std::path::PathBuf>,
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
        let session = Session::new(catalog, progress);
        println!("menus loaded in {} ms", t0.elapsed().as_millis());
        Ok(Self {
            front,
            session,
            tags,
            seed,
            data: data.to_path_buf(),
            progress_file: progress_file.map(Path::to_path_buf),
        })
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
            if next_demo == 2.0 {
                events.push(UiEvent::PointerMoved {
                    x: first_click.0.into(),
                    y: first_click.1.into(),
                });
                events.push(UiEvent::Button {
                    left: true,
                    pressed: true,
                });
                events.push(UiEvent::Button {
                    left: true,
                    pressed: false,
                });
            } else {
                for pressed in [true, false] {
                    events.push(UiEvent::Key {
                        key: UiKey::Return,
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
        let mut chosen = None;
        for request in session.take_requests() {
            match request {
                Request::LoadGame(game) => {
                    chosen = Some(match game.film {
                        Some(film) if !game.restore => Exit::Film(film),
                        Some(_) => {
                            println!("menu: loading a saved game is not supported yet");
                            continue;
                        }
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
