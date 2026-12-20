use std::sync::Arc;

use crate::controls::list::list_flags;
use crate::core::{CANVAS_BLACK, Dialog, DialogCanvasHost, DialogStack, Hit, TICKS_PER_SECOND};
use crate::resources::Resources;
use crate::screens::briefing::{self, BriefingStyle};
use crate::screens::main_menu::{self, Background, Layout};
use crate::screens::metaserver::{MetaserverFrame, MetaserverFrameOutput};
use crate::screens::postgame;
use crate::screens::{OpenScreen, ScreenFrame};
use crate::{MenuCanvas, controls::prol::PrologueGpuLayer};
use mandrake_common::FourCC;
use mandrake_session::net::{DEFAULT_PORT, NetScreen};
use mandrake_session::tfl::TflGame;
use mandrake_session::{
    Action, Briefing, FrameInput, FrameOutput, MainMenu, MetaserverAction, MetaserverSettings,
    NewGame, Postgame, Screen, Session, SoundCue, Text, UiEvent,
};
use mandrake_tag::font::Bitmap32;
use mandrake_tag::tfl::menus::TFL_METASERVER_MUSIC;
use mandrake_tag::{Rect, TagArchive};

pub mod endi;
pub mod lobby;
pub mod metaserver;
pub mod net;
pub mod notice;
pub mod options;

pub const CANVAS: (u32, u32) = (640, 480);
const BLACK: u32 = CANVAS_BLACK;

pub(crate) fn tag_data(archive: &TagArchive, group: &[u8; 4], id: FourCC) -> Option<Vec<u8>> {
    if group == b"stli"
        && id == DELETE_QUESTIONS
        && archive.find_tag_by_id(FourCC::new(*group), id).is_none()
    {
        return delete_questions(archive);
    }
    let e = archive.find_tag_by_id(FourCC::new(*group), id)?;
    let data = archive.get_tag_data(e).ok()?;
    if group == b"stli"
        && (id == RESTORING_STRINGS
            || id == TRADE_STRINGS
            || id == METASERVER_STRINGS
            || id == NET_STRINGS)
    {
        return Some(mandrake_session::tfl::style_codes(&data));
    }
    if group == b"stli" && id == GAME_OPTION_STRINGS {
        return Some(game_option_strings(&data));
    }
    if group == b"bina" && id == SERD {
        return Some(with_rename_film(&data));
    }
    if group == b"bina" && id == net::NESP {
        return Some(convert_dialog_style_codes(&data));
    }
    Some(data)
}

fn convert_dialog_style_codes(data: &[u8]) -> Vec<u8> {
    use mandrake_tag::dialog::{DIALOG_HEADER_SIZE as HEADER, DIALOG_ITEM_SIZE as ITEM};
    let Some(count) = data
        .get(2..4)
        .map(|b| i16::from_be_bytes([b[0], b[1]]))
        .and_then(|c| usize::try_from(c).ok())
    else {
        return data.to_vec();
    };
    let tail = HEADER + ITEM * count;
    if data.len() <= tail {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..tail]);
    out.extend_from_slice(&mandrake_session::tfl::style_codes(&data[tail..]));
    out
}

fn with_rename_film(data: &[u8]) -> Vec<u8> {
    use crate::screens::films::{RENAME, REPLAY_LAST, VIEW};
    use mandrake_tag::dialog::{DIALOG_HEADER_SIZE as HEADER, DIALOG_ITEM_SIZE as ITEM};
    let be16 = |o: usize| data.get(o..o + 2).map(|b| i16::from_be_bytes([b[0], b[1]]));
    let Some(count) = be16(2).and_then(|c| usize::try_from(c).ok()) else {
        return data.to_vec();
    };
    let tail = HEADER + ITEM * count;
    if data.len() < tail {
        return data.to_vec();
    }
    let at = |id: i16| {
        (0..count)
            .map(|i| HEADER + ITEM * i)
            .find(|&o| be16(o + 6) == Some(id))
    };
    let (Some(view), Some(replay), None) = (at(VIEW), at(REPLAY_LAST), at(RENAME)) else {
        return data.to_vec();
    };
    let step = be16(replay + 0x12).unwrap_or(0) - be16(view + 0x12).unwrap_or(0);
    let mut item = data[replay..replay + ITEM].to_vec();
    item[6..8].copy_from_slice(&RENAME.to_be_bytes());
    for o in [0x12, 0x16] {
        let x = i16::from_be_bytes([item[o], item[o + 1]]) + step;
        item[o..o + 2].copy_from_slice(&x.to_be_bytes());
    }
    let mut names_end = tail;
    for _ in 0..count {
        match data[names_end..].iter().position(|&b| b == 0) {
            Some(n) => names_end += n + 1,
            None => return data.to_vec(),
        }
    }
    let mut out = Vec::with_capacity(data.len() + ITEM + RENAME_FILM.len() + 1);
    out.extend_from_slice(&data[..2]);
    out.extend_from_slice(&((count + 1) as i16).to_be_bytes());
    out.extend_from_slice(&data[4..tail]);
    out.extend_from_slice(&item);
    out.extend_from_slice(&data[tail..names_end]);
    out.extend_from_slice(RENAME_FILM);
    out.push(0);
    out.extend_from_slice(&data[names_end..]);
    out
}

const RENAME_FILM: &[u8] = b"Rename Film";

const DELETE_QUESTIONS: FourCC = FourCC(*b"irp!");

fn delete_questions(archive: &TagArchive) -> Option<Vec<u8>> {
    let e = archive.find_tag_by_id(FourCC(*b"bina"), crate::screens::film_manage::SU01)?;
    let def =
        mandrake_tag::dialog::DialogDefinition::from_bytes(&archive.get_tag_data(e).ok()?).ok()?;
    let text = &def.item(crate::screens::film_manage::QUESTION as u32)?.name;
    let at = text.windows(2).position(|w| w == b"^0")?;
    let line = [&text[..at], b"%s", &text[at + 2..]].concat();
    let mut out = [line.as_slice(); 4].join(&b'\r');
    out.push(0);
    Some(out)
}

const GAME_OPTION_STRINGS: FourCC = FourCC(*b"ingo");

fn game_option_strings(data: &[u8]) -> Vec<u8> {
    const TFL_LINES: usize = 29;
    let lines = mandrake_tag::mesh_links::string_list_lines(data);
    if lines.len() != TFL_LINES {
        return data.to_vec();
    }
    let mut out: Vec<&[u8]> = lines.iter().map(Vec::as_slice).collect();
    out.insert(11, b"Deathmatch");
    for (at, line) in [
        (23, &b"No Alliances"[..]),
        (24, b"Server is Neutral Observer"),
        (25, b"No Overhead Map"),
        (26, b"Deathmatch"),
    ] {
        out.insert(at, line);
    }
    let mut joined = out.join(&b'\r');
    joined.push(0);
    mandrake_session::tfl::style_codes(&joined)
}

const TRADE_STRINGS: FourCC = FourCC(*b"inut");
const RESTORING_STRINGS: FourCC = FourCC(*b"in05");
const METASERVER_STRINGS: FourCC = FourCC(*b"inms");
const NET_STRINGS: FourCC = FourCC(*b"inmn");
const METASERVER_ROOM_ART: FourCC = FourCC(*b"inrg");

pub const MAIN: FourCC = FourCC(*b"main");
pub const NEGA: FourCC = FourCC(*b"nega");
pub const SERD: FourCC = FourCC(*b"serd");
pub const PRDI: FourCC = FourCC(*b"prdi");

const fn main_layout(background2: bool) -> Layout {
    Layout {
        dialog: MAIN,
        art: MAIN,
        flags: if background2 { 0x90 } else { 0x15 },
        background: if background2 {
            Background::Dialog(9)
        } else {
            Background::BitmapItem(8)
        },
        version: VERSION_TEXT,
    }
}

pub const VERSION_TEXT: &[u8] = b"|i1.5-mandrake|p";

const NEGA_OK: i16 = 1;
const NEGA_CANCEL: i16 = 2;
const NEGA_LEVELS: i16 = 3;
const NEGA_DIFFICULTIES: i16 = 4;

const EDIT_RING: mandrake_tag::font::RgbColor = [0; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    Main,
    NewGame,
    Films,
    Prologue,
    Epilogue,
    SavedGames,
    FilmReport,
    Restoring,
    Net,
    NetLobby,
    NetBarrier,
    NetEnd,
    NetNotice(notice::Kind),
}

const NARRATION_STYLE: BriefingStyle = BriefingStyle {
    caption_below_art: true,
};

pub struct MenuInput<'a> {
    pub events: &'a [UiEvent],
    pub now_ms: u64,
    pub shift: bool,
    pub ctrl: bool,
    pub g_held: bool,
    pub music_busy: bool,
}

#[derive(Debug, Default)]
pub struct MenuOutput {
    pub actions: Vec<Action>,
    pub metaserver_actions: Vec<MetaserverAction>,
    pub sounds: Vec<SoundCue>,
    pub clicked_urls: Vec<Text>,
}

pub struct TflDialogs {
    archive: Arc<TagArchive>,
    inrg_override: Option<Arc<[u8]>>,
    res: Resources,
    stack: DialogStack,
    shown: Option<Shown>,
    metaserver: metaserver::TflMetaserverController,
    metaserver_settings: Option<MetaserverSettings>,
    metaserver_host_port: u16,
    metaserver_game_name: Text,
    host: DialogCanvasHost,
    prologue_scroll: Option<(Rect, f32, i32, bool)>,
    main: Option<Box<dyn OpenScreen>>,
    levels: Vec<FourCC>,
    narration: Option<(Box<dyn OpenScreen>, Briefing)>,
    epilogue: Option<Box<dyn OpenScreen>>,
    shared: Option<Box<dyn OpenScreen>>,
}

impl TflDialogs {
    pub fn new(archive: TagArchive) -> Self {
        Self::with_shared_archive(Arc::new(archive))
    }

    pub fn with_shared_archive(archive: Arc<TagArchive>) -> Self {
        let res = Self::resources_for(Arc::clone(&archive), None);
        Self {
            archive,
            inrg_override: None,
            res,
            stack: DialogStack::tfl(),
            shown: None,
            metaserver: metaserver::TflMetaserverController::new(),
            metaserver_settings: None,
            metaserver_host_port: DEFAULT_PORT,
            metaserver_game_name: Text::default(),
            host: DialogCanvasHost::new(CANVAS),
            prologue_scroll: None,
            main: None,
            levels: Vec::new(),
            narration: None,
            epilogue: None,
            shared: None,
        }
    }

    fn resources_for(archive: Arc<TagArchive>, inrg_override: Option<Arc<[u8]>>) -> Resources {
        let mut res = Resources::from_source(move |group, id| {
            if group == FourCC(*b".256")
                && id == METASERVER_ROOM_ART
                && let Some(bytes) = inrg_override.as_ref()
            {
                return Some(bytes.to_vec());
            }
            tag_data(&archive, &group.0, id)
        });
        res.set_edit_ring(EDIT_RING);
        res
    }

    fn sync_archive(&mut self, archive: &Arc<TagArchive>) -> bool {
        if Arc::ptr_eq(&self.archive, archive) {
            return false;
        }
        self.archive = Arc::clone(archive);
        self.res = Self::resources_for(Arc::clone(&self.archive), self.inrg_override.clone());
        self.host.mark_dirty(true, true);
        true
    }

    pub fn set_metaserver_room_art(&mut self, inrg: Option<Vec<u8>>) {
        let next: Option<Arc<[u8]>> = inrg.map(Arc::from);
        if self.inrg_override.as_deref() == next.as_deref() {
            return;
        }
        self.inrg_override = next;
        self.res = Self::resources_for(Arc::clone(&self.archive), self.inrg_override.clone());
        self.host.mark_dirty(true, true);
    }

    pub fn set_metaserver_settings(&mut self, settings: Option<MetaserverSettings>) {
        self.metaserver_settings = settings;
    }

    pub fn set_metaserver_host_port(&mut self, port: u16) {
        self.metaserver_host_port = port;
    }

    pub fn set_metaserver_game_name(&mut self, name: Text) {
        self.metaserver_game_name = name;
    }

    pub fn top(&self) -> Option<&Dialog> {
        self.stack.top()
    }

    pub fn canvas(&self) -> &Bitmap32 {
        self.host.canvas_or_init(|| self.render_canvas())
    }

    pub fn menu_canvas(&mut self) -> MenuCanvas<'_> {
        self.host.compose_static(CANVAS, &self.stack);
        let prologue: Option<PrologueGpuLayer<'_>> = self
            .stack
            .iter()
            .find_map(|d| d.gpu_prologue())
            .map(|(_, p)| p);
        MenuCanvas {
            canvas: self.host.static_canvas(),
            revision: self.host.static_revision(),
            size: CANVAS,
            backdrop: None,
            prologue,
            scroll: self.prologue_scroll,
            fade_to_black: 0.0,
        }
    }

    pub fn stack(&self) -> &DialogStack {
        &self.stack
    }

    pub fn reset(&mut self) {
        self.stack.clear();
        self.shown = None;
        self.metaserver.clear();
        self.prologue_scroll = None;
        self.main = None;
        self.levels.clear();
        self.narration = None;
        self.epilogue = None;
        self.shared = None;
        self.host.reset();
    }

    pub fn frame(&mut self, session: &Session, input: &MenuInput<'_>) -> MenuOutput {
        let mut out = MenuOutput::default();
        let Some(tfl) = session.tfl() else {
            return out;
        };
        self.sync_archive(&tfl.archive);
        if let Some(ms) = session.metaserver_screen() {
            if self.shown.is_some()
                || self.main.is_some()
                || self.epilogue.is_some()
                || self.shared.is_some()
                || self.narration.is_some()
            {
                self.shown = None;
                self.main = None;
                self.epilogue = None;
                self.shared = None;
                self.narration = None;
            }
            let was_active = self.metaserver.is_active();
            let behind_layout = layout(tfl);
            let behind_menu = MainMenu {
                multiplayer: true,
                ..behind(tfl)
            };
            self.stack.place((CANVAS.0 as i32, CANVAS.1 as i32));
            if self.metaserver.ensure_open(
                &ms,
                Some((&behind_layout, &behind_menu)),
                &mut self.res,
                &mut self.stack,
            ) {
                self.host.mark_dirty(true, true);
                self.stack.place((CANVAS.0 as i32, CANVAS.1 as i32));
            }
            let mut hits = Vec::new();
            self.stack.set_shift_held(input.shift);
            for event in input.events {
                self.stack.event(event, &mut hits);
            }
            let (now_tick, ticks) = self.host.advance_tick(input.now_ms);
            self.stack.tick(ticks, now_tick, &mut hits);
            let frame_input = FrameInput {
                now_ms: input.now_ms,
                size: CANVAS,
                events: input.events,
                sound_busy: input.music_busy,
                shift_held: input.shift,
                ctrl_held: input.ctrl,
            };
            let mut ms_out = MetaserverFrameOutput::default();
            self.metaserver.frame(
                &ms,
                &mut MetaserverFrame {
                    stack: &mut self.stack,
                    res: &mut self.res,
                    input: &frame_input,
                    now_tick,
                    ticks,
                    hits: &hits,
                    host_port: self.metaserver_host_port,
                    host_game_name: &self.metaserver_game_name,
                    out: &mut ms_out,
                },
            );
            if !was_active || !input.music_busy {
                out.sounds.push(SoundCue::Music(TFL_METASERVER_MUSIC));
            }
            out.actions.extend(ms_out.actions);
            out.metaserver_actions.extend(ms_out.metaserver_actions);
            out.sounds.extend(ms_out.sounds);
            out.clicked_urls.extend(ms_out.clicked_urls);
            let (any_dirty, static_dirty) = self.stack.redraw_with_static(&self.res, now_tick);
            self.host.mark_dirty(any_dirty, static_dirty);
            self.prologue_scroll = DialogCanvasHost::prologue_scroll(&self.stack);
            return out;
        }
        if self.metaserver.is_active() {
            self.metaserver.clear();
            self.stack.clear();
            self.shown = None;
            self.host.mark_dirty(true, true);
            out.sounds.push(SoundCue::Stop);
        }
        let screen = session.screen();
        let want = match screen {
            Screen::MainMenu(_) => Shown::Main,
            Screen::NewGame(_) => Shown::NewGame,
            Screen::Films(_) => Shown::Films,
            Screen::Briefing(_) => Shown::Prologue,
            Screen::Postgame(_) => Shown::Epilogue,
            Screen::SavedGames(_) => Shown::SavedGames,
            Screen::Restoring(_) => Shown::Restoring,
            Screen::FilmReport(_) => Shown::FilmReport,
            Screen::Net(NetScreen::Lobby(_) | NetScreen::GameOptions(_)) => Shown::NetLobby,
            Screen::Net(NetScreen::Postgame(..)) => Shown::NetEnd,
            Screen::Net(NetScreen::EndBarrier { .. }) => Shown::NetBarrier,
            Screen::Net(n) if let Some(kind) = notice::kind(&n) => Shown::NetNotice(kind),
            Screen::Net(n) if net::is_tfl_screen(&n) => Shown::Net,
            _ => return out,
        };
        let session_settings = session.metaserver_settings();
        self.stack.set_shift_held(input.shift);
        self.stack.place((CANVAS.0 as i32, CANVAS.1 as i32));
        if self.shown != Some(want) {
            self.open(tfl, &screen, session_settings, &mut out);
            self.shown = Some(want);
            self.host.mark_dirty(true, true);
            self.stack.place((CANVAS.0 as i32, CANVAS.1 as i32));
        }
        let mut hits = Vec::new();
        for event in input.events {
            self.stack.event(event, &mut hits);
        }
        let (now_tick, ticks) = self.host.advance_tick(input.now_ms);
        self.stack.tick(ticks, now_tick, &mut hits);
        match want {
            Shown::Main => {
                self.main_frame(&screen, input, now_tick, ticks, &hits, &mut out);
            }
            Shown::NewGame => self.new_game_frame(&hits, &mut out),
            Shown::Prologue => {
                self.narration_frame(input, now_tick, ticks, &hits, &mut out);
            }
            Shown::Epilogue => {
                if let Screen::Postgame(page) = screen {
                    self.epilogue_frame(page, input, now_tick, ticks, &hits, &mut out);
                }
            }
            Shown::Films
            | Shown::SavedGames
            | Shown::Restoring
            | Shown::FilmReport
            | Shown::Net
            | Shown::NetLobby
            | Shown::NetBarrier
            | Shown::NetEnd
            | Shown::NetNotice(_) => {
                self.shared_frame(
                    &screen,
                    session_settings,
                    input,
                    now_tick,
                    ticks,
                    &hits,
                    &mut out,
                );
            }
        }
        let (any_dirty, static_dirty) = self.stack.redraw_with_static(&self.res, now_tick);
        self.host.mark_dirty(any_dirty, static_dirty);
        self.prologue_scroll = DialogCanvasHost::prologue_scroll(&self.stack);
        out
    }

    fn open(
        &mut self,
        tfl: &TflGame,
        screen: &Screen<'_>,
        session_settings: Option<&MetaserverSettings>,
        out: &mut MenuOutput,
    ) {
        self.stack.clear();
        self.main = None;
        self.epilogue = None;
        self.shared = None;
        match *screen {
            Screen::SavedGames(saves) => {
                let menu = MainMenu {
                    saved_games: true,
                    ..behind(tfl)
                };
                if let Some(d) = main_menu::dialog(&layout(tfl), &menu, &mut self.res) {
                    self.stack.push(d);
                }
                self.shared = crate::screens::saved_games::open_over_game(
                    saves,
                    &mut self.res,
                    &mut self.stack,
                );
            }
            Screen::Net(net @ (NetScreen::Lobby(_) | NetScreen::GameOptions(_))) => {
                self.shared = lobby::open(&net, &mut self.res, &mut self.stack);
            }
            Screen::Net(NetScreen::Postgame(..)) => {
                self.shared = endi::open(screen, &mut self.res, &mut self.stack);
            }
            Screen::Net(NetScreen::EndBarrier { .. }) => {
                self.shared = crate::screens::open(screen, &mut self.res, &mut self.stack);
            }
            Screen::Net(n) if notice::is_notice(&n) => {
                if !matches!(n, NetScreen::Notice(_)) {
                    self.shared = notice::open(&n, &mut self.res, &mut self.stack);
                } else {
                    let menu = MainMenu {
                        multiplayer: true,
                        ..behind(tfl)
                    };
                    if let Some(d) = main_menu::dialog(&layout(tfl), &menu, &mut self.res) {
                        self.stack.push(d);
                    }
                    self.shared = notice::open(&n, &mut self.res, &mut self.stack);
                }
            }
            Screen::Net(net) => {
                let menu = MainMenu {
                    multiplayer: true,
                    ..behind(tfl)
                };
                if let Some(d) = main_menu::dialog(&layout(tfl), &menu, &mut self.res) {
                    self.stack.push(d);
                }
                let settings = self.metaserver_settings.as_ref().or(session_settings);
                self.shared = net::open(&net, settings, &mut self.res, &mut self.stack);
            }
            Screen::Restoring(restoring) => {
                out.sounds.push(SoundCue::Stop);
                self.shared =
                    crate::screens::restoring::open(restoring, &mut self.res, &mut self.stack);
            }
            Screen::Postgame(page) => {
                out.sounds.push(SoundCue::Stop);
                self.epilogue = postgame::open(page, &mut self.res, &mut self.stack);
            }
            Screen::MainMenu(menu) => {
                self.main =
                    main_menu::open_with(&layout(tfl), menu, &mut self.res, &mut self.stack);
            }
            Screen::NewGame(new_game) => {
                if let Some(d) = main_menu::dialog(&layout(tfl), &behind(tfl), &mut self.res) {
                    self.stack.push(d);
                }
                if let Some(d) = self.new_game(new_game) {
                    self.stack.push(d);
                }
            }
            Screen::Films(films) => {
                out.sounds.push(SoundCue::Stop);
                self.shared = crate::screens::films::open(films, &mut self.res, &mut self.stack);
            }
            Screen::FilmReport(report) => {
                out.sounds.push(SoundCue::Stop);
                self.shared =
                    crate::screens::film_report::open(report, &mut self.res, &mut self.stack);
            }
            Screen::Briefing(narration) => {
                out.sounds.push(SoundCue::Stop);
                let data = Briefing {
                    narration: None,
                    ..narration.clone()
                };
                self.narration =
                    briefing::open_styled(&data, &mut self.res, &mut self.stack, NARRATION_STYLE)
                        .map(|open| (open, data));
                if self.stack.find_mut(PRDI).is_some()
                    && let Some(music) = narration.narration
                {
                    out.sounds.push(SoundCue::Narration(music));
                }
            }
            _ => {}
        }
    }

    fn main_frame(
        &mut self,
        screen: &Screen<'_>,
        input: &MenuInput<'_>,
        now_tick: u64,
        ticks: i32,
        hits: &[Hit],
        out: &mut MenuOutput,
    ) {
        let Some(open) = self.main.as_mut() else {
            return;
        };
        let frame_input = FrameInput {
            now_ms: input.now_ms,
            size: CANVAS,
            events: input.events,
            sound_busy: input.music_busy,
            shift_held: input.shift || input.g_held,
            ctrl_held: input.ctrl,
        };
        let mut done = FrameOutput::default();
        open.frame(
            screen,
            &mut ScreenFrame {
                stack: &mut self.stack,
                res: &mut self.res,
                input: &frame_input,
                now_tick,
                ticks,
                hits,
                out: &mut done,
            },
        );
        out.actions.extend(done.actions);
        out.sounds.extend(done.sounds);
    }

    #[allow(clippy::too_many_arguments)]
    fn shared_frame(
        &mut self,
        screen: &Screen<'_>,
        session_settings: Option<&MetaserverSettings>,
        input: &MenuInput<'_>,
        now_tick: u64,
        ticks: i32,
        hits: &[Hit],
        out: &mut MenuOutput,
    ) {
        let Some(open) = self.shared.as_mut() else {
            return;
        };
        let settings = self.metaserver_settings.as_ref().or(session_settings);
        open.sync_metaserver_settings(settings, &mut self.stack, &mut self.res);
        let frame_input = FrameInput {
            now_ms: input.now_ms,
            size: CANVAS,
            events: input.events,
            sound_busy: input.music_busy,
            shift_held: input.shift,
            ctrl_held: input.ctrl,
        };
        let mut done = FrameOutput::default();
        open.frame(
            screen,
            &mut ScreenFrame {
                stack: &mut self.stack,
                res: &mut self.res,
                input: &frame_input,
                now_tick,
                ticks,
                hits,
                out: &mut done,
            },
        );
        open.drain_metaserver_actions(&mut out.metaserver_actions);
        open.drain_clicked_urls(&mut out.clicked_urls);
        out.actions.extend(done.actions);
        out.sounds.extend(done.sounds);
    }

    fn new_game(&mut self, new_game: &NewGame) -> Option<Dialog> {
        let def = self.res.dialog(NEGA)?;
        let res = &mut self.res;
        let mut d = Dialog::new(&def, NEGA, 0x18, res);
        d.set_background(res.art(FourCC(*b"inng")), 0);
        d.set_list_unfocusable(NEGA_DIFFICULTIES);
        if let Some(list) = d.control_mut(NEGA_DIFFICULTIES).and_then(|c| c.list_mut()) {
            list.set_flag(list_flags::FOCUSABLE, false);
            list.set_flag(list_flags::FRAME, false);
            for (i, d) in new_game.difficulties.iter().enumerate() {
                list.add_row(&d.name.0, i as i32, true);
            }
            list.select_value(i32::from(new_game.difficulty));
        }
        if let Some(list) = d.control_mut(NEGA_LEVELS).and_then(|c| c.list_mut()) {
            list.set_double_click_item(NEGA_OK);
            list.set_flag(list_flags::FOCUS_RING, false);
            list.set_flag(list_flags::FRAME, false);
            let look = crate::controls::list::EntryLook {
                listed: true,
                order: 0,
            };
            for (i, level) in new_game.levels.iter().enumerate() {
                list.add_unmarked_entry(&level.name.0, i as i32, look);
            }
            if let Some(first) = new_game
                .levels
                .iter()
                .position(|l| Some(l.mesh) == new_game.level)
            {
                list.select(first);
            }
        }
        d.set_focus(NEGA_LEVELS);
        d.set_default_item(NEGA_OK);
        d.set_cancel_item(NEGA_CANCEL);
        self.levels = new_game.levels.iter().map(|l| l.mesh).collect();
        Some(d)
    }

    fn new_game_frame(&mut self, hits: &[Hit], out: &mut MenuOutput) {
        for hit in hits.iter().filter(|h| h.dialog == NEGA) {
            match hit.item {
                NEGA_OK => {
                    let Some(d) = self.stack.find_mut(NEGA) else {
                        continue;
                    };
                    let level = d
                        .control(NEGA_LEVELS)
                        .and_then(|c| c.list())
                        .and_then(|l| l.selected_value())
                        .and_then(|v| self.levels.get(v as usize).copied());
                    let difficulty = d
                        .control(NEGA_DIFFICULTIES)
                        .and_then(|c| c.list())
                        .and_then(|l| l.selected_value())
                        .unwrap_or(2) as i16;
                    match level {
                        Some(level) => out.actions.extend([
                            Action::ChooseLevel(level),
                            Action::ChooseDifficulty(difficulty),
                            Action::StartLevel,
                        ]),
                        None => out.actions.push(Action::Cancel),
                    }
                }
                NEGA_CANCEL => out.actions.push(Action::Cancel),
                _ => {}
            }
        }
    }

    fn narration_frame(
        &mut self,
        input: &MenuInput<'_>,
        now_tick: u64,
        ticks: i32,
        hits: &[Hit],
        out: &mut MenuOutput,
    ) {
        let Some((open, data)) = self.narration.as_mut() else {
            out.actions.push(Action::BriefingDone);
            return;
        };
        let frame_input = FrameInput {
            now_ms: input.now_ms,
            size: CANVAS,
            events: input.events,
            sound_busy: input.music_busy,
            shift_held: input.shift,
            ctrl_held: input.ctrl,
        };
        let mut done = FrameOutput::default();
        open.frame(
            &Screen::Briefing(data),
            &mut ScreenFrame {
                stack: &mut self.stack,
                res: &mut self.res,
                input: &frame_input,
                now_tick,
                ticks,
                hits,
                out: &mut done,
            },
        );
        out.sounds.extend(done.sounds);
        if done
            .actions
            .iter()
            .any(|a| matches!(a, mandrake_session::Action::BriefingDone))
        {
            self.narration = None;
            out.actions.push(Action::BriefingDone);
        }
    }

    fn epilogue_frame(
        &mut self,
        page: &Postgame,
        input: &MenuInput<'_>,
        now_tick: u64,
        ticks: i32,
        hits: &[Hit],
        out: &mut MenuOutput,
    ) {
        let Some(open) = self.epilogue.as_mut() else {
            return;
        };
        let frame_input = FrameInput {
            now_ms: input.now_ms,
            size: CANVAS,
            events: input.events,
            sound_busy: input.music_busy,
            shift_held: input.shift,
            ctrl_held: input.ctrl,
        };
        let mut done = FrameOutput::default();
        open.frame(
            &Screen::Postgame(page),
            &mut ScreenFrame {
                stack: &mut self.stack,
                res: &mut self.res,
                input: &frame_input,
                now_tick,
                ticks,
                hits,
                out: &mut done,
            },
        );
        for sound in done.sounds {
            if let SoundCue::Ambient(id) | SoundCue::Music(id) = sound {
                out.sounds.push(SoundCue::Music(id));
            }
        }
        for action in done.actions {
            match action {
                Action::NextLevel
                | Action::SkipLevel
                | Action::RestartLevel
                | Action::LastSavedGame
                | Action::QuitToMenu => {
                    self.epilogue = None;
                    out.actions.push(action);
                    break;
                }
                Action::SaveFilm | Action::SaveFilmAs(_) | Action::Cancel => {
                    out.actions.push(action);
                }
                _ => {}
            }
        }
    }

    fn render_canvas(&self) -> Bitmap32 {
        let mut bitmap = self.host.clone_or_compose_static(CANVAS, BLACK, |b| {
            for d in self.stack.iter() {
                crate::core::blit(b, d.bounds(), d.bitmap());
            }
        });
        let now_tick = self.host.now_tick();
        for d in self.stack.iter() {
            d.draw_prologues(&self.res, now_tick, &mut bitmap);
        }
        bitmap
    }
}

const SPRITE_CACHE_PROMPT_ID: FourCC = FourCC(*b"spcp");
const PROMPT_BUILD: i16 = 1;
const PROMPT_SKIP: i16 = 2;
const PROMPT_TITLE: i16 = 3;
const PROMPT_BODY: i16 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpriteCachePromptChoice {
    BuildCache,
    Skip,
}

pub struct TflSpriteCachePrompt {
    res: Resources,
    stack: DialogStack,
    canvas: Bitmap32,
    revision: u64,
    composed: Option<u64>,
    tick: Option<u64>,
}

impl TflSpriteCachePrompt {
    pub fn new(archive: std::sync::Arc<TagArchive>, is_integrated_or_cpu: bool) -> Option<Self> {
        let mut res = Resources::from_source(move |group, id| tag_data(&archive, &group.0, id));
        res.set_edit_ring(EDIT_RING);
        res.art(FourCC(*b"baie"))?;
        let def = mandrake_tag::dialog::DialogDefinition {
            version: 0,
            rect: Rect::new(0, 0, 212, 440),
            items: Vec::new(),
        };
        let mut dialog = Dialog::new(
            &def,
            SPRITE_CACHE_PROMPT_ID,
            crate::core::dialog_flags::CENTERED | crate::core::dialog_flags::MODAL,
            &mut res,
        );

        let body: &[u8] = if is_integrated_or_cpu {
            b"Mandrake can build a one-time sprite interpolation cache to smooth Myth: The Fallen Lords unit animations.\r\r|bIntegrated or software graphics detected:|p building the cache uses the GPU and may take several minutes.\r\rYou can change this setting anytime in the launcher (Sprite Interpolation)."
        } else {
            b"Mandrake can build a one-time sprite interpolation cache to smooth Myth: The Fallen Lords unit animations.\r\rThis uses your GPU: it is fast on a discrete GPU, or may take several minutes on integrated graphics.\r\rYou can change this setting anytime in the launcher (Sprite Interpolation)."
        };

        let stat = FourCC(*b"stat");
        let butt = FourCC(*b"butt");
        dialog.add_control(
            stat,
            PROMPT_TITLE,
            Rect::new(18, 22, 38, 418),
            b"|bSprite Interpolation Cache|p",
            &mut res,
        );
        dialog.add_control(
            stat,
            PROMPT_BODY,
            Rect::new(44, 22, 166, 418),
            body,
            &mut res,
        );
        dialog.add_control(
            butt,
            PROMPT_SKIP,
            Rect::new(172, 200, 194, 292),
            b"Skip",
            &mut res,
        );
        dialog.add_control(
            butt,
            PROMPT_BUILD,
            Rect::new(172, 304, 194, 418),
            b"Build Cache",
            &mut res,
        );
        dialog.set_default_item(PROMPT_BUILD);
        dialog.set_cancel_item(PROMPT_SKIP);

        let mut stack = DialogStack::tfl();
        stack.place((CANVAS.0 as i32, CANVAS.1 as i32));
        stack.push(dialog);
        stack.redraw(&res, 0);
        Some(Self {
            res,
            stack,
            canvas: Bitmap32::new(CANVAS.0 as i32, CANVAS.1 as i32, BLACK),
            revision: 1,
            composed: None,
            tick: None,
        })
    }

    pub fn handle_events(
        &mut self,
        events: &[UiEvent],
        now_ms: u64,
    ) -> Option<SpriteCachePromptChoice> {
        let mut hits = Vec::new();
        for event in events {
            self.stack.event(event, &mut hits);
        }
        let now_tick = now_ms * TICKS_PER_SECOND / 1000;
        let ticks = now_tick.saturating_sub(self.tick.unwrap_or(now_tick)) as i32;
        self.tick = Some(now_tick);
        self.stack.tick(ticks, now_tick, &mut hits);
        if self.stack.redraw(&self.res, now_tick) {
            self.revision = self.revision.wrapping_add(1);
        }
        for hit in hits {
            if hit.dialog == SPRITE_CACHE_PROMPT_ID {
                if hit.item == PROMPT_BUILD {
                    return Some(SpriteCachePromptChoice::BuildCache);
                }
                if hit.item == PROMPT_SKIP {
                    return Some(SpriteCachePromptChoice::Skip);
                }
            }
        }
        None
    }

    pub fn menu_canvas(&mut self) -> MenuCanvas<'_> {
        if self.composed != Some(self.revision) {
            let now_tick = self.tick.unwrap_or(0);
            self.stack.redraw(&self.res, now_tick);
            self.canvas.pixels.fill(BLACK);
            for d in self.stack.iter() {
                crate::core::blit(&mut self.canvas, d.bounds(), d.bitmap());
            }
            self.composed = Some(self.revision);
        }
        MenuCanvas {
            canvas: &self.canvas,
            revision: self.revision,
            size: CANVAS,
            backdrop: None,
            prologue: None,
            scroll: None,
            fade_to_black: 0.0,
        }
    }
}

pub struct TflProgressScreen {
    res: Resources,
    stack: DialogStack,
    canvas: Bitmap32,
    revision: u64,
    composed: Option<u64>,
    tick: Option<u64>,
    last_text: String,
    last_fraction: i16,
}

impl TflProgressScreen {
    pub fn new(archive: std::sync::Arc<TagArchive>) -> Option<Self> {
        let mut res = Resources::from_source(move |group, id| tag_data(&archive, &group.0, id));
        res.set_edit_ring(EDIT_RING);
        let def = res.dialog(crate::screens::restoring::PRDB)?;
        let mut dialog = Dialog::new(&def, crate::screens::restoring::PRDB, 0x58, &mut res);
        dialog.set_background(res.art(FourCC(*b"inbp")), 0);
        dialog.set_visible(crate::screens::restoring::CANCEL, true);
        dialog.set_cancel_item(crate::screens::restoring::CANCEL);
        if let Some((item, bar)) = dialog
            .control_mut(crate::screens::restoring::BAR)
            .and_then(|c| c.progress_mut())
        {
            bar.set_color(item, crate::controls::progress::TFL_COLOR);
            bar.set_fraction(item, 0);
        }
        let mut stack = DialogStack::tfl();
        stack.place((CANVAS.0 as i32, CANVAS.1 as i32));
        stack.push(dialog);
        Some(Self {
            res,
            stack,
            canvas: Bitmap32::new(CANVAS.0 as i32, CANVAS.1 as i32, BLACK),
            revision: 1,
            composed: None,
            tick: None,
            last_text: String::new(),
            last_fraction: -1,
        })
    }

    pub fn handle_events(&mut self, events: &[UiEvent], now_ms: u64) -> bool {
        let mut hits = Vec::new();
        for event in events {
            self.stack.event(event, &mut hits);
        }
        let now_tick = now_ms * TICKS_PER_SECOND / 1000;
        let ticks = now_tick.saturating_sub(self.tick.unwrap_or(now_tick)) as i32;
        self.tick = Some(now_tick);
        self.stack.tick(ticks, now_tick, &mut hits);
        if self.stack.redraw(&self.res, now_tick) {
            self.revision = self.revision.wrapping_add(1);
        }
        hits.iter().any(|h| {
            h.dialog == crate::screens::restoring::PRDB
                && h.item == crate::screens::restoring::CANCEL
        })
    }

    pub fn update(&mut self, text: &str, fraction: i16) {
        let frac = fraction.clamp(0, 256);
        if self.last_text == text && self.last_fraction == frac {
            return;
        }
        if let Some(dialog) = self.stack.find_mut(crate::screens::restoring::PRDB) {
            if self.last_text != text {
                dialog.set_static_text(crate::screens::restoring::TEXT, text.as_bytes());
                self.last_text = text.to_string();
            }
            if self.last_fraction != frac {
                if let Some((item, bar)) = dialog
                    .control_mut(crate::screens::restoring::BAR)
                    .and_then(|c| c.progress_mut())
                {
                    bar.set_fraction(item, frac);
                }
                self.last_fraction = frac;
            }
        }
        self.stack.redraw(&self.res, self.tick.unwrap_or(0));
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn menu_canvas(&mut self) -> MenuCanvas<'_> {
        if self.composed != Some(self.revision) {
            self.stack.redraw(&self.res, self.tick.unwrap_or(0));
            self.canvas.pixels.fill(BLACK);
            for d in self.stack.iter() {
                crate::core::blit(&mut self.canvas, d.bounds(), d.bitmap());
            }
            self.composed = Some(self.revision);
        }
        MenuCanvas {
            canvas: &self.canvas,
            revision: self.revision,
            size: CANVAS,
            backdrop: None,
            prologue: None,
            scroll: None,
            fade_to_black: 0.0,
        }
    }
}

pub(crate) fn push_main_menu_behind(res: &mut Resources, stack: &mut DialogStack) -> Option<()> {
    let menu = MainMenu {
        new_game: true,
        tutorial: true,
        multiplayer: true,
        ..MainMenu::default()
    };
    stack.push(main_menu::dialog(&main_layout(false), &menu, res)?);
    Some(())
}

const fn layout(tfl: &TflGame) -> Layout {
    main_layout(tfl.prefs.menu_background2)
}

fn behind(tfl: &TflGame) -> MainMenu {
    MainMenu {
        new_game: true,
        tutorial: true,
        films: tfl.has_films(),
        intro: tfl.has_intro(),
        ..MainMenu::default()
    }
}

pub const QUDI: FourCC = FourCC(*b"qudi");

pub struct TflQuitDialog {
    res: Resources,
    stack: DialogStack,
    canvas: Bitmap32,
    revision: u64,
    tick: Option<u64>,
    shift_held: bool,
    open: Option<(crate::screens::ScreenKind, Box<dyn OpenScreen>)>,
}

impl TflQuitDialog {
    pub fn open(archive: TagArchive) -> Option<Self> {
        Self::open_shared(Arc::new(archive))
    }

    pub fn open_shared(archive: Arc<TagArchive>) -> Option<Self> {
        let mut res = Resources::from_source(move |group, id| tag_data(&archive, &group.0, id));
        res.set_edit_ring(EDIT_RING);
        res.dialog(QUDI)?;
        Some(Self {
            res,
            stack: DialogStack::tfl(),
            canvas: Bitmap32::new(CANVAS.0 as i32, CANVAS.1 as i32, 0),
            revision: 1,
            tick: None,
            shift_held: false,
            open: None,
        })
    }

    pub fn set_shift_held(&mut self, shift: bool) {
        self.shift_held = shift;
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn modeless_rect(&self) -> Option<[i32; 4]> {
        use crate::screens::ScreenKind;
        let top = self.stack.top()?;
        (self.open.as_ref().map(|(k, _)| *k) == Some(ScreenKind::UnitTrading)
            && top.id == crate::screens::unit_trading::UNTR)
            .then(|| {
                let b = top.bounds();
                [b.left, b.top, b.width(), b.height()]
            })
    }

    pub fn stack(&self) -> &DialogStack {
        &self.stack
    }

    pub fn frame(&mut self, session: &Session, events: &[UiEvent], now_ms: u64) -> Vec<Action> {
        self.frame_screen(&session.screen(), events, now_ms)
    }

    pub fn frame_screen(
        &mut self,
        screen: &Screen<'_>,
        events: &[UiEvent],
        now_ms: u64,
    ) -> Vec<Action> {
        self.frame_screen_with_shift(screen, events, now_ms, self.shift_held)
    }

    pub fn frame_screen_with_shift(
        &mut self,
        screen: &Screen<'_>,
        events: &[UiEvent],
        now_ms: u64,
        shift_held: bool,
    ) -> Vec<Action> {
        use crate::screens::ScreenKind;
        self.shift_held = shift_held;
        let kind = ScreenKind::of(screen);
        let wanted = kind.over_the_game() && kind != ScreenKind::Playing;
        let mut opened = false;
        if self.open.as_ref().map(|(k, _)| *k) != Some(kind) {
            self.stack.clear();
            self.open = None;
            if wanted {
                self.open = crate::screens::open(screen, &mut self.res, &mut self.stack)
                    .map(|open| (kind, open));
                self.stack.place((CANVAS.0 as i32, CANVAS.1 as i32));
                opened = self.open.is_some();
            }
            if !opened {
                self.compose();
                self.revision += 1;
            }
        }
        let Some((_, open)) = self.open.as_mut() else {
            return Vec::new();
        };
        let mut hits = Vec::new();
        self.stack.set_shift_held(shift_held);
        for event in events {
            self.stack.event(event, &mut hits);
        }
        let now_tick = now_ms * TICKS_PER_SECOND / 1000;
        let ticks = now_tick.saturating_sub(self.tick.unwrap_or(now_tick)) as i32;
        self.tick = Some(now_tick);
        self.stack.tick(ticks, now_tick, &mut hits);
        let input = FrameInput {
            now_ms,
            size: CANVAS,
            events,
            sound_busy: false,
            shift_held,
            ctrl_held: false,
        };
        let mut out = FrameOutput::default();
        open.frame(
            screen,
            &mut ScreenFrame {
                stack: &mut self.stack,
                res: &mut self.res,
                input: &input,
                now_tick,
                ticks,
                hits: &hits,
                out: &mut out,
            },
        );
        self.stack.place((CANVAS.0 as i32, CANVAS.1 as i32));
        if self.stack.redraw(&self.res, now_tick) || opened || self.revision == 1 {
            self.compose();
            self.revision += 1;
        }
        out.actions
    }

    pub fn canvas(&self) -> &Bitmap32 {
        &self.canvas
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn bounds(&self) -> Rect {
        self.stack
            .iter()
            .map(|d| d.bounds())
            .reduce(|a, b| {
                Rect::new(
                    a.top.min(b.top),
                    a.left.min(b.left),
                    a.bottom.max(b.bottom),
                    a.right.max(b.right),
                )
            })
            .unwrap_or(Rect::new(0, 0, 0, 0))
    }

    fn compose(&mut self) {
        self.canvas.pixels.fill(0);
        for d in self.stack.iter() {
            crate::core::blit(&mut self.canvas, d.bounds(), d.bitmap());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::main_menu::BUTTONS;

    use mandrake_tag::tfl::menus::TFL_MAIN_MENU;

    #[test]
    fn tfls_buttons_are_myth_iis() {
        let tfl: Vec<(i16, i32, char)> = TFL_MAIN_MENU
            .iter()
            .map(|b| (b.item as i16, i32::from(b.art), b.key as char))
            .collect();
        assert_eq!(tfl, BUTTONS);
    }

    #[test]
    fn tfl_dialogs_refreshes_resources_after_plugin_switch() {
        use mandrake_session::net::{NetEvent, Networking};
        use mandrake_session::{GameEvent, Progress};
        use mandrake_tag::tfl::gor::{GorHeader, GorTagHeader};

        type GorTagSpec<'a> = ([u8; 4], [u8; 4], &'a str, &'a [u8]);

        fn build_gor(name: &str, checksum: u32, gor_type: u16, tags: &[GorTagSpec<'_>]) -> Vec<u8> {
            let mut out = vec![0u8; GorHeader::DATA_START as usize];
            let mut dir = Vec::new();
            for &(group, id, tag_name, payload) in tags {
                let mut entry = [0u8; GorTagHeader::SIZE];
                let nb = tag_name.as_bytes();
                let nlen = nb.len().min(31);
                entry[..nlen].copy_from_slice(&nb[..nlen]);
                entry[0x20..0x24].copy_from_slice(&group);
                entry[0x24..0x28].copy_from_slice(&id);
                entry[0x2a..0x2c].copy_from_slice(&1u16.to_be_bytes());
                entry[0x30..0x34].copy_from_slice(&(out.len() as u32).to_be_bytes());
                entry[0x34..0x38].copy_from_slice(&(payload.len() as u32).to_be_bytes());
                entry[0x3c..0x40].copy_from_slice(&GorTagHeader::SIGNATURE.0);
                out.extend_from_slice(payload);
                dir.extend_from_slice(&entry);
            }
            let dir_off = out.len() as u32;
            out[0..2].copy_from_slice(&gor_type.to_be_bytes());
            out[2..4].copy_from_slice(&1u16.to_be_bytes());
            let nb = name.as_bytes();
            let nlen = nb.len().min(31);
            out[4..4 + nlen].copy_from_slice(&nb[..nlen]);
            out[0x24..0x28].copy_from_slice(&checksum.to_be_bytes());
            out[0x28..0x2c].copy_from_slice(&dir_off.to_be_bytes());
            out[0x2c..0x2e].copy_from_slice(&(tags.len() as u16).to_be_bytes());
            out[0x2e..0x30].copy_from_slice(&(GorTagHeader::SIZE as u16).to_be_bytes());
            out.extend_from_slice(&dir);
            out
        }

        let tmp = std::env::temp_dir().join(format!(
            "mandrake_tfl_dialogs_archive_refresh_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let tags_dir = tmp.join("tags");
        let plugins_dir = tags_dir.join("plugins");
        std::fs::create_dir_all(&plugins_dir).unwrap();

        let mut base_mesh = vec![0u8; 0x110];
        base_mesh[0x4c..0x50].copy_from_slice(&0x1u32.to_be_bytes());
        std::fs::write(
            tags_dir.join("ARTSOUND.GOR"),
            build_gor(
                "ARTSOUND",
                0x1111_0000,
                0,
                &[(*b"soun", *b"s001", "snd", &[1, 2, 3, 4])],
            ),
        )
        .unwrap();
        std::fs::write(
            tags_dir.join("TAGS.GOR"),
            build_gor(
                "TAGS",
                0x0000_2222,
                0,
                &[(*b"mesh", *b"58cm", "51 base", &base_mesh)],
            ),
        )
        .unwrap();
        std::fs::write(
            tags_dir.join("PRIVATE.GOR"),
            build_gor(
                "PRIVATE",
                0x22cb_50e1,
                0,
                &[(*b"text", *b"t001", "priv", b"hi")],
            ),
        )
        .unwrap();
        std::fs::write(
            plugins_dir.join("mod_art.gor"),
            build_gor(
                "Art Plugin",
                0xdead_beef,
                1,
                &[(*b".256", *b"zp00", "zp00 pregame", b"PLUGIN_ART")],
            ),
        )
        .unwrap();

        let checksums = mandrake_tag::tag_files::tfl_data_checksums(&tmp, None).unwrap();
        let game = TflGame::new(&tmp, None).unwrap();
        let initial_archive = Arc::clone(&game.archive);
        let mut dialogs = TflDialogs::with_shared_archive(initial_archive);
        let mut session = Session::new_tfl(game, Some(Progress::default()), checksums);
        session.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
            settings: mandrake_session::net::NetSettings {
                name: Text(b"Host".to_vec()),
                ..Default::default()
            },
            plugins: Vec::new(),
            foundation_checksum: 0,
            allow_downloads: false,
            server: None,
        }))));
        session.act(Action::Multiplayer);
        session.act(Action::Ok);
        session.act(Action::HostGame {
            name: Text(b"Game".to_vec()),
            password: Text::default(),
            port: 3453,
        });
        session.game_event(GameEvent::Net(NetEvent::Listening));
        session.act(Action::OpenOptions);

        let input = MenuInput {
            events: &[],
            now_ms: 0,
            shift: false,
            ctrl: false,
            g_held: false,
            music_busy: false,
        };
        dialogs.frame(&session, &input);
        assert!(
            dialogs
                .res
                .tag(FourCC(*b".256"), FourCC(*b"zp00"))
                .is_none()
        );

        session.act(Action::SelectTflPlugin(0xdead_beef));
        dialogs.frame(&session, &input);
        assert_eq!(
            dialogs
                .res
                .tag(FourCC(*b".256"), FourCC(*b"zp00"))
                .as_deref(),
            Some(&b"PLUGIN_ART"[..])
        );

        session.act(Action::SelectTflPlugin(0x22cb_50e1));
        dialogs.frame(&session, &input);
        assert!(
            dialogs
                .res
                .tag(FourCC(*b".256"), FourCC(*b"zp00"))
                .is_none()
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn set_metaserver_room_art_overrides_only_inrg_and_survives_sync_archive() {
        use mandrake_tag::tfl::GorTagHeader;

        let make_tag = |group: [u8; 4], id: [u8; 4], data: &[u8]| {
            (
                GorTagHeader {
                    name: String::new(),
                    name_bytes: [0; 32],
                    group: FourCC(group),
                    id: FourCC(id),
                    reserved: 0,
                    version: 1,
                    unknown_2c: 0,
                    flags: 0,
                    offset: 0,
                    size: data.len() as u32,
                    user_data: 0,
                },
                data.to_vec(),
            )
        };

        let archive_a = Arc::new(TagArchive::from_tfl_tags(
            "tfl-a",
            vec![
                make_tag(*b".256", *b"inrg", b"STOCK_INRG"),
                make_tag(*b".256", *b"megr", b"STOCK_MEGR"),
                make_tag(*b".256", *b"nepi", b"STOCK_NEPI"),
                make_tag(*b"bina", *b"medi", b"STOCK_MEDI"),
                make_tag(*b"bina", *b"ne#1", b"STOCK_NE#1"),
                make_tag(*b"bina", *b"nesp", b"STOCK_NESP"),
                make_tag(*b"stli", *b"inms", b"STOCK_INMS\0"),
                make_tag(*b"stli", *b"inmn", b"STOCK_INMN\0"),
            ],
        ));
        let archive_b = Arc::new(TagArchive::from_tfl_tags(
            "tfl-b",
            vec![
                make_tag(*b".256", *b"inrg", b"OTHER_INRG"),
                make_tag(*b"bina", *b"medi", b"OTHER_MEDI"),
            ],
        ));

        let mut dialogs = TflDialogs::with_shared_archive(Arc::clone(&archive_a));
        assert_eq!(
            dialogs
                .res
                .tag(FourCC(*b".256"), FourCC(*b"inrg"))
                .as_deref(),
            Some(&b"STOCK_INRG"[..])
        );

        dialogs.set_metaserver_room_art(Some(b"PLUGIN_INRG".to_vec()));
        assert_eq!(
            dialogs
                .res
                .tag(FourCC(*b".256"), FourCC(*b"inrg"))
                .as_deref(),
            Some(&b"PLUGIN_INRG"[..])
        );
        assert_eq!(
            dialogs
                .res
                .tag(FourCC(*b".256"), FourCC(*b"megr"))
                .as_deref(),
            Some(&b"STOCK_MEGR"[..])
        );
        assert_eq!(
            dialogs
                .res
                .tag(FourCC(*b".256"), FourCC(*b"nepi"))
                .as_deref(),
            Some(&b"STOCK_NEPI"[..])
        );
        assert_eq!(
            dialogs
                .res
                .tag(FourCC(*b"bina"), FourCC(*b"medi"))
                .as_deref(),
            Some(&b"STOCK_MEDI"[..])
        );
        assert_eq!(
            dialogs
                .res
                .tag(FourCC(*b"bina"), FourCC(*b"ne#1"))
                .as_deref(),
            Some(&b"STOCK_NE#1"[..])
        );
        assert_eq!(
            dialogs
                .res
                .tag(FourCC(*b"bina"), FourCC(*b"nesp"))
                .as_deref(),
            Some(&b"STOCK_NESP"[..])
        );
        assert_eq!(
            dialogs
                .res
                .tag(FourCC(*b"stli"), FourCC(*b"inms"))
                .as_deref(),
            Some(&b"STOCK_INMS\0"[..])
        );
        assert_eq!(
            dialogs
                .res
                .tag(FourCC(*b"stli"), FourCC(*b"inmn"))
                .as_deref(),
            Some(&b"STOCK_INMN\0"[..])
        );

        assert!(dialogs.sync_archive(&archive_b));
        assert_eq!(
            dialogs
                .res
                .tag(FourCC(*b".256"), FourCC(*b"inrg"))
                .as_deref(),
            Some(&b"PLUGIN_INRG"[..])
        );
        assert_eq!(
            dialogs
                .res
                .tag(FourCC(*b"bina"), FourCC(*b"medi"))
                .as_deref(),
            Some(&b"OTHER_MEDI"[..])
        );

        dialogs.set_metaserver_room_art(None);
        assert_eq!(
            dialogs
                .res
                .tag(FourCC(*b".256"), FourCC(*b"inrg"))
                .as_deref(),
            Some(&b"OTHER_INRG"[..])
        );
    }
}
