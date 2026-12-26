use crate::app::cutscene::{self, Cutscene};
use crate::app::input::WheelNotches;
use crate::app::menu_sound::{MenuSound, NO_MENU_MUSIC};
use crate::app::myth2_scene::Myth2Scene;
use crate::app::shell::{
    Shell, ShellGpu, ShellHost, acquire_surface, clear_target, idle_control_flow,
};
use crate::app::sound::sound_preference_flags;
use crate::args::{Args, BudgetOverlay, ScriptStep};
use crate::audio_out::AudioLink;
use crate::clock::Instant;
use crate::interface_config::InterfaceConfig;
use crate::map_load::MeshQuery;
use crate::settings::{self, SavedProgress};
use crate::window_surface::{self, SurfaceTimeoutLog};
use mandrake_common::FourCC;
use mandrake_dialogs::EngineDialogs;
use mandrake_render::{DrawInterface, InterfaceFrame, InterfacePresenter};
use mandrake_session::{
    Action, Catalog, FrameInput, FrontEnd, GameEvent, Overlay, Progress, Request, Screen, Session,
    UiEvent, UiKey,
};
use mandrake_tag::TagLookup;
use mandrake_tag::mesh_links::CampaignTags;
use mandrake_tag::tag_files::{
    dialog_tag_files_with_metaserver, engine_interface_tag_files_with_options,
};
use mandrake_view::interface_picture::InterfaceFilter;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tracing::{debug, info, warn};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::EventLoop;
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};

pub(super) const MENU_TITLE: &str = "Myth II: Soulblighter";

pub(crate) fn run_menu(args: Args) -> anyhow::Result<()> {
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(idle_control_flow());
    let mut host = ShellHost::new(args);
    let mut game = Myth2Scene::new();
    game.start_menu(&mut host)?;
    crate::app::shell::run_event_loop(event_loop, Shell::new(host, Box::new(game)))?;
    Ok(())
}

pub(crate) trait WindowFrontEnd: FrontEnd + DrawInterface {
    fn frame_with_metaserver(
        &mut self,
        screen: &Screen<'_>,
        _metaserver: Option<&mandrake_session::MetaserverScreen<'_>>,
        input: &FrameInput<'_>,
    ) -> mandrake_dialogs::MetaserverFrameOutput {
        let base = self.frame(screen, input);
        mandrake_dialogs::MetaserverFrameOutput {
            actions: base.actions,
            metaserver_actions: Vec::new(),
            sounds: base.sounds,
            clicked_urls: Vec::new(),
        }
    }

    fn frame_with_metaserver_and_fetch(
        &mut self,
        screen: &Screen<'_>,
        metaserver: Option<&mandrake_session::MetaserverScreen<'_>>,
        _plugin_fetch: Option<&mandrake_session::plugin_fetch::PluginFetchModal>,
        input: &FrameInput<'_>,
    ) -> mandrake_dialogs::MetaserverFrameOutput {
        self.frame_with_metaserver(screen, metaserver, input)
    }

    fn invalidate_plugin_art_cache(&mut self) {}

    fn font(&self) -> Option<&mandrake_tag::font::FontFamily> {
        None
    }

    fn locale(&self) -> Option<&mandrake_tag::font::TextLocale> {
        None
    }

    fn has_active_text_input(&self) -> bool {
        false
    }

    fn set_metaserver_settings(&mut self, _settings: Option<mandrake_session::MetaserverSettings>) {
    }

    fn set_metaserver_host_port(&mut self, _port: u16) {}

    fn set_metaserver_game_name(&mut self, _name: mandrake_session::Text) {}

    fn reload_metaserver_tags(
        &mut self,
        _game_dir: &Path,
        _interface: Option<&str>,
        _metaserver: Option<&str>,
        _seed: u32,
    ) -> anyhow::Result<()> {
        Ok(())
    }
}

fn build_dialog_resources(
    game_dir: &Path,
    mut interface: Option<&str>,
    metaserver: Option<&str>,
    seed: u32,
    art_cache_gen: Arc<AtomicU64>,
) -> anyhow::Result<mandrake_dialogs::resources::Resources> {
    let mut files = dialog_tag_files_with_metaserver(game_dir, interface, metaserver);
    if !files.missing_plugins.is_empty() {
        warn!(
            "menus: {:?} isn't installed in {}: using the stock art",
            files.missing_plugins,
            game_dir.display()
        );
        interface = None;
        files = dialog_tag_files_with_metaserver(game_dir, None, metaserver);
    }
    if !files.complete() {
        return Err(crate::IncompleteGameDataError::from_tag_files(game_dir, &files).into());
    }
    let game_dir = game_dir.to_path_buf();
    let interface_plugin = interface.map(str::to_owned);
    let metaserver_plugin = metaserver.map(str::to_owned);
    let art_cache: std::cell::RefCell<Option<(u64, Vec<String>, TagLookup)>> =
        std::cell::RefCell::new(None);
    let mut res = mandrake_dialogs::resources::Resources::new(TagLookup::open(&files));
    res.set_random_seed(seed);
    res.set_campaign_art(Box::new(move |plugins, id| {
        campaign_art(
            &game_dir,
            &art_cache,
            art_cache_gen.load(Ordering::Acquire),
            interface_plugin.as_deref(),
            metaserver_plugin.as_deref(),
            plugins,
            id,
        )
    }));
    Ok(res)
}

fn engine_front_end(
    game_dir: &Path,
    config: InterfaceConfig,
    ui_filter: Option<InterfaceFilter>,
    metaserver: Option<&str>,
    seed: u32,
) -> anyhow::Result<Box<dyn WindowFrontEnd>> {
    let art_cache_gen = Arc::new(AtomicU64::new(0));
    let res = build_dialog_resources(
        game_dir,
        config.menu_art.plugin_name(),
        metaserver,
        seed,
        Arc::clone(&art_cache_gen),
    )?;
    let filter = ui_filter.unwrap_or_else(|| config.menu_filter.into());
    Ok(Box::new(DialogsWindow::new(
        EngineDialogs::with_resources(res).with_menu_filter(filter),
        art_cache_gen,
    )))
}

struct DialogsWindow {
    dialogs: EngineDialogs,
    gpu: Option<InterfacePresenter>,
    art_cache_gen: Arc<AtomicU64>,
}

impl DialogsWindow {
    fn new(dialogs: EngineDialogs, art_cache_gen: Arc<AtomicU64>) -> Self {
        Self {
            dialogs,
            gpu: None,
            art_cache_gen,
        }
    }
}

impl FrontEnd for DialogsWindow {
    fn frame(
        &mut self,
        screen: &Screen<'_>,
        input: &FrameInput<'_>,
    ) -> mandrake_session::FrameOutput {
        self.dialogs.frame(screen, input)
    }

    fn modeless_rect(&self) -> Option<[i32; 4]> {
        self.dialogs.modeless_rect()
    }
}

impl DrawInterface for DialogsWindow {
    fn draw(&mut self, frame: &mut InterfaceFrame<'_>) {
        let gpu = self
            .gpu
            .get_or_insert_with(|| InterfacePresenter::new(frame));
        let filter = self.dialogs.menu_filter();
        gpu.draw(frame, self.dialogs.picture(frame.size), filter);
    }
}

impl WindowFrontEnd for DialogsWindow {
    fn frame_with_metaserver(
        &mut self,
        screen: &Screen<'_>,
        metaserver: Option<&mandrake_session::MetaserverScreen<'_>>,
        input: &FrameInput<'_>,
    ) -> mandrake_dialogs::MetaserverFrameOutput {
        self.dialogs
            .frame_with_metaserver(screen, metaserver, input)
    }

    fn frame_with_metaserver_and_fetch(
        &mut self,
        screen: &Screen<'_>,
        metaserver: Option<&mandrake_session::MetaserverScreen<'_>>,
        plugin_fetch: Option<&mandrake_session::plugin_fetch::PluginFetchModal>,
        input: &FrameInput<'_>,
    ) -> mandrake_dialogs::MetaserverFrameOutput {
        self.dialogs
            .frame_with_metaserver_and_fetch(screen, metaserver, plugin_fetch, input)
    }

    fn invalidate_plugin_art_cache(&mut self) {
        self.art_cache_gen.fetch_add(1, Ordering::Release);
        self.dialogs.invalidate_plugin_art_cache();
    }

    fn font(&self) -> Option<&mandrake_tag::font::FontFamily> {
        self.dialogs.font(0).map(|f| &**f)
    }

    fn locale(&self) -> Option<&mandrake_tag::font::TextLocale> {
        Some(self.dialogs.locale())
    }

    fn has_active_text_input(&self) -> bool {
        self.dialogs
            .stack()
            .top()
            .filter(|d| d.is_panel_visible())
            .is_some_and(|d| {
                let focus = d.focus();
                focus >= 0
                    && d.control(focus)
                        .is_some_and(|c| c.item.live() && c.edit().is_some())
            })
    }

    fn set_metaserver_settings(&mut self, settings: Option<mandrake_session::MetaserverSettings>) {
        self.dialogs.set_metaserver_settings(settings);
    }

    fn set_metaserver_host_port(&mut self, port: u16) {
        self.dialogs.set_metaserver_host_port(port);
    }

    fn set_metaserver_game_name(&mut self, name: mandrake_session::Text) {
        self.dialogs.set_metaserver_game_name(name);
    }

    fn reload_metaserver_tags(
        &mut self,
        game_dir: &Path,
        interface: Option<&str>,
        metaserver: Option<&str>,
        seed: u32,
    ) -> anyhow::Result<()> {
        self.art_cache_gen.fetch_add(1, Ordering::Release);
        let res = build_dialog_resources(
            game_dir,
            interface,
            metaserver,
            seed,
            Arc::clone(&self.art_cache_gen),
        )?;
        self.dialogs.reload_resources(res);
        Ok(())
    }
}

fn campaign_art(
    game_dir: &Path,
    cache: &std::cell::RefCell<Option<(u64, Vec<String>, TagLookup)>>,
    generation: u64,
    interface: Option<&str>,
    metaserver: Option<&str>,
    plugins: &[String],
    id: FourCC,
) -> Option<Vec<u8>> {
    let mut cached = cache.borrow_mut();
    let matches = cached
        .as_ref()
        .is_some_and(|(gen_id, keys, _)| *gen_id == generation && keys.as_slice() == plugins);
    if !matches {
        let names: Vec<&str> = plugins.iter().map(String::as_str).collect();
        *cached = Some((
            generation,
            plugins.to_vec(),
            TagLookup::open(&engine_interface_tag_files_with_options(
                game_dir, &names, interface, metaserver,
            )),
        ));
    }
    cached.as_ref()?.2.get(FourCC(*b".256"), id)
}

fn build_menu_tags_and_catalog(
    game_dir: &Path,
    metaserver: Option<&str>,
    disabled_plugins: &[String],
) -> (CampaignTags, Catalog) {
    let all_tags = CampaignTags::open_with_options(game_dir, metaserver, &[]);
    let catalog = if disabled_plugins.is_empty() {
        Catalog::from_tags(&all_tags)
    } else {
        let visible_tags = CampaignTags::open_with_options(game_dir, metaserver, disabled_plugins);
        Catalog::from_tags(&visible_tags)
    };
    (all_tags, catalog)
}

fn log_menu_action(action: &Action) {
    match action {
        Action::HostGame { port, .. } => debug!("menu: HostGame {{ port: {port}, .. }}"),
        Action::JoinByAddress { .. } => debug!("menu: JoinByAddress {{ .. }}"),
        Action::JoinLanGame { .. } => debug!("menu: JoinLanGame {{ .. }}"),
        Action::SetGamePassword(_) => debug!("menu: SetGamePassword(<REDACTED>)"),
        other => debug!("menu: {other:?}"),
    }
}

fn log_metaserver_action(action: &mandrake_session::MetaserverAction) {
    use mandrake_session::MetaserverAction;
    match action {
        MetaserverAction::UpdateLogin {
            save_password,
            update_appearance,
            ..
        } => debug!(
            "menu: metaserver UpdateLogin {{ save_password: {save_password}, update_appearance: {update_appearance}, .. }}"
        ),
        MetaserverAction::Connect {
            guest,
            save_password,
            update_appearance,
            ..
        } => debug!(
            "menu: metaserver Connect {{ guest: {guest}, save_password: {save_password}, update_appearance: {update_appearance}, .. }}"
        ),
        MetaserverAction::ConnectTransient {
            guest,
            update_appearance,
            ..
        } => debug!(
            "menu: metaserver ConnectTransient {{ guest: {guest}, update_appearance: {update_appearance}, .. }}"
        ),
        MetaserverAction::HostGame { port, autohost, .. } => {
            debug!("menu: metaserver HostGame {{ port: {port}, autohost: {autohost}, .. }}")
        }
        MetaserverAction::SubmitGamePassword(_) => {
            debug!("menu: metaserver SubmitGamePassword(<REDACTED>)")
        }
        other => debug!("menu: metaserver {other:?}"),
    }
}

fn answer_to_unbuilt_screen(screen: &Screen<'_>) -> Option<Action> {
    match screen {
        Screen::CampaignEnd(_) => Some(Action::NarrationDone),
        _ => None,
    }
}

fn read_progress(path: Option<&Path>, game_dir: &Path) -> (Progress, bool) {
    let saved = match path {
        Some(path) => settings::load_progress(path, game_dir),
        None => Ok(SavedProgress::None),
    };
    let read = match saved {
        Ok(SavedProgress::Own(text)) => Progress::from_text(&text),
        Ok(SavedProgress::GamePreferences(bytes)) => Progress::import_game2(&bytes),
        Ok(SavedProgress::None) => Ok(Progress::default()),
        Err(e) => Err(e),
    };
    match read {
        Ok(progress) => (progress, path.is_some()),
        Err(e) => {
            warn!("progress: {e}; starting fresh, and it won't be saved over");
            (Progress::default(), false)
        }
    }
}

fn walk_to_level(session: &mut Session, mesh: FourCC, difficulty: i16) -> anyhow::Result<()> {
    if mesh == mandrake_session::rules::TUTORIAL {
        session.act(Action::Tutorial);
        return Ok(());
    }
    session.act(Action::NewGame {
        all_levels: true,
        include_secret: true,
    });
    let campaigns = match session.screen() {
        Screen::NewGame(new_game) => new_game.campaigns.len(),
        _ => 0,
    };
    for index in 0..campaigns {
        session.act(Action::ChooseCampaign {
            index,
            all_levels: true,
            include_secret: true,
        });
        let listed = matches!(session.screen(), Screen::NewGame(new_game)
            if new_game.levels.iter().any(|l| l.mesh == mesh && l.selectable));
        if listed {
            session.act(Action::ChooseLevel(mesh));
            session.act(Action::ChooseDifficulty(difficulty));
            session.act(Action::StartLevel);
            return Ok(());
        }
    }
    anyhow::bail!("--session: no campaign lists mesh {}", mesh.as_str())
}

fn walk_to_film(menu: &mut Menu, film: &Path) -> anyhow::Result<()> {
    let wanted = film
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("--replay {film:?} has no file name"))?
        .to_string_lossy()
        .as_bytes()
        .to_vec();
    menu.session.act(Action::OpenFilms);
    if menu.session.take_requests().contains(&Request::ListFilms) {
        menu.list_films();
    }
    let row = match menu.session.screen() {
        Screen::Films(_) => menu
            .tags
            .as_ref()
            .map(|tags| mandrake_session::films::list_folder(&menu.game_dir, tags))
            .and_then(|folder| folder.films.iter().position(|f| f.file_name == wanted)),
        _ => None,
    };
    let Some(row) = row else {
        anyhow::bail!(
            "--session: no film {film:?} in {}",
            menu.game_dir
                .join(mandrake_session::films::FOLDER)
                .display()
        );
    };
    menu.session.act(Action::ChooseFilm(row));
    menu.session.act(Action::ViewFilm);
    if !matches!(menu.session.screen(), Screen::Loading(_)) {
        anyhow::bail!("--session: film {film:?} can't be played");
    }
    Ok(())
}

fn walk_to_save(menu: &mut Menu, save: &Path) -> anyhow::Result<()> {
    let wanted = save
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("--replay {save:?} has no file name"))?
        .to_string_lossy()
        .as_bytes()
        .to_vec();
    menu.session.act(Action::OpenSavedGames);
    if menu.session.take_requests().contains(&Request::ListSaves) {
        menu.list_saves();
    }
    let row = match menu.session.screen() {
        Screen::SavedGames(saves) => saves.names.iter().position(|n| n.0 == wanted),
        _ => None,
    };
    let Some(row) = row else {
        anyhow::bail!(
            "--session: no save {save:?} in {}",
            menu.game_dir
                .join(mandrake_session::saves::FOLDER)
                .display()
        );
    };
    menu.session.act(Action::ChooseSave(row));
    menu.session.act(Action::OpenSave);
    if !matches!(menu.session.screen(), Screen::Loading(_)) {
        anyhow::bail!("--session: save {save:?} can't be loaded");
    }
    Ok(())
}

fn is_saved_game(path: &Path) -> bool {
    let mut head = [0u8; 40];
    crate::game_files::open(path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head))
        .is_ok_and(|()| mandrake_session::saves::is_save(&head))
}

pub(crate) fn ui_event(event: &WindowEvent) -> Option<UiEvent> {
    let mut wheel = WheelNotches::default();
    let mut out = Vec::with_capacity(1);
    push_ui_event(event, &mut wheel, &mut out);
    out.into_iter().next()
}

fn push_ui_event(event: &WindowEvent, wheel: &mut WheelNotches, out: &mut Vec<UiEvent>) {
    match event {
        WindowEvent::CursorMoved { position, .. } => out.push(UiEvent::PointerMoved {
            x: position.x.floor() as i32,
            y: position.y.floor() as i32,
        }),
        WindowEvent::MouseInput { state, button, .. } => {
            let left = match button {
                MouseButton::Left => true,
                MouseButton::Right => false,
                _ => return,
            };
            out.push(UiEvent::Button {
                left,
                pressed: *state == ElementState::Pressed,
            });
        }
        WindowEvent::MouseWheel { delta, .. } => {
            let notches = wheel.push(*delta);
            let dir = if notches > 0 { 1 } else { -1 };
            for _ in 0..notches.unsigned_abs() {
                out.push(UiEvent::Wheel(dir));
            }
        }
        _ => {}
    }
}

fn ui_key(code: KeyCode) -> Option<UiKey> {
    use KeyCode as K;
    Some(match code {
        K::Enter | K::NumpadEnter => UiKey::Return,
        K::Escape => UiKey::Escape,
        K::Space => UiKey::Space,
        K::Tab => UiKey::Tab,
        K::Backspace => UiKey::Backspace,
        K::Delete => UiKey::Delete,
        K::ArrowLeft => UiKey::Left,
        K::ArrowRight => UiKey::Right,
        K::ArrowUp => UiKey::Up,
        K::ArrowDown => UiKey::Down,
        K::Home => UiKey::Home,
        K::End => UiKey::End,
        K::PageUp => UiKey::PageUp,
        K::PageDown => UiKey::PageDown,
        K::KeyA => UiKey::Char('a'),
        K::KeyB => UiKey::Char('b'),
        K::KeyC => UiKey::Char('c'),
        K::KeyD => UiKey::Char('d'),
        K::KeyE => UiKey::Char('e'),
        K::KeyF => UiKey::Char('f'),
        K::KeyG => UiKey::Char('g'),
        K::KeyH => UiKey::Char('h'),
        K::KeyI => UiKey::Char('i'),
        K::KeyJ => UiKey::Char('j'),
        K::KeyK => UiKey::Char('k'),
        K::KeyL => UiKey::Char('l'),
        K::KeyM => UiKey::Char('m'),
        K::KeyN => UiKey::Char('n'),
        K::KeyO => UiKey::Char('o'),
        K::KeyP => UiKey::Char('p'),
        K::KeyQ => UiKey::Char('q'),
        K::KeyR => UiKey::Char('r'),
        K::KeyS => UiKey::Char('s'),
        K::KeyT => UiKey::Char('t'),
        K::KeyU => UiKey::Char('u'),
        K::KeyV => UiKey::Char('v'),
        K::KeyW => UiKey::Char('w'),
        K::KeyX => UiKey::Char('x'),
        K::KeyY => UiKey::Char('y'),
        K::KeyZ => UiKey::Char('z'),
        K::Digit0 => UiKey::Char('0'),
        K::Digit1 => UiKey::Char('1'),
        K::Digit2 => UiKey::Char('2'),
        K::Digit3 => UiKey::Char('3'),
        K::Digit4 => UiKey::Char('4'),
        K::Digit5 => UiKey::Char('5'),
        K::Digit6 => UiKey::Char('6'),
        K::Digit7 => UiKey::Char('7'),
        K::Digit8 => UiKey::Char('8'),
        K::Digit9 => UiKey::Char('9'),
        _ => return None,
    })
}

pub(crate) fn key_events(
    code: PhysicalKey,
    pressed: bool,
    repeat: bool,
    text: Option<&str>,
    held: ModifiersState,
    out: &mut Vec<UiEvent>,
) {
    if let PhysicalKey::Code(code) = code
        && let Some(key) = ui_key(code)
    {
        out.push(UiEvent::Key {
            key,
            pressed,
            repeat,
            shift: held.shift_key(),
            alt: held.alt_key(),
        });
    }
    if pressed && !held.alt_key() && !held.control_key() {
        out.extend(
            text.unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control())
                .map(UiEvent::Text),
        );
    }
}

pub(crate) struct Menu {
    session: Session,
    front_end: Box<dyn WindowFrontEnd>,
    events: Vec<UiEvent>,
    event_buf: Vec<UiEvent>,
    wheel_notches: WheelNotches,
    clock: Instant,
    timeouts: SurfaceTimeoutLog,
    sound: MenuSound,
    fade: Option<mandrake_render::ScreenFade>,
    pub(super) config: InterfaceConfig,
    game_dir: PathBuf,
    metaserver_plugin: Option<String>,
    seed: u32,
    disabled_plugins: Vec<String>,
    pending_clicked_urls: Vec<mandrake_session::Text>,
    progress_path: Option<PathBuf>,
    script: VecDeque<ScriptStep>,
    pub(super) fail_next_load: bool,
    budget_frames: u32,
    shift_held: bool,
    ctrl_held: bool,
    front_end_dirty: bool,
    tags: Option<CampaignTags>,
    on_menu: bool,
    front_end_on_briefing: bool,
    briefing_drawn: bool,
    cutscene: Option<Cutscene>,
    audio: Option<AudioLink>,
    menu_filter: InterfaceFilter,
    m3_in_m2_enabled: bool,
    mandrake_m3_dir: Option<PathBuf>,
    m3_in_m2_catalog: Option<mandrake_m3_in_m2::M3MapsetCatalog>,
    m3_preview_cache: RefCell<HashMap<(u32, FourCC), Option<mandrake_session::PreviewImage>>>,
    pub(super) menu_console: crate::dev_console::DevConsole,
    console_renderer: crate::dev_console::DevConsoleRenderer,
    console_overlay: Option<mandrake_render::overlay::OverlayRenderer>,
    pub(super) score_reported_for_match: bool,
    pub(super) cli_metaserver_host: Option<String>,
}

impl Menu {
    pub(super) fn new(args: &Args, audio: Option<AudioLink>) -> anyhow::Result<Self> {
        if let Some(error) = crate::args::session_error(args) {
            anyhow::bail!(error);
        }
        let config = crate::interface_config::load(args.conf.as_deref(), args.headless)
            .with_menu_art(args.menu_art.clone());
        let game_dir = args
            .archive
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| anyhow::anyhow!("--archive {:?} has no game folder", args.archive))?
            .to_path_buf();
        let seed = crate::clock::SystemTime::now()
            .duration_since(crate::clock::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let ui_filter = args.ui_filter.map(Into::into);
        let persist =
            crate::conf::persist_imported_profile(args.conf.as_deref(), args.is_headless());
        let saved_metaserver =
            settings::load_user_metaserver_settings_with_persist(Some(&game_dir), persist)
                .unwrap_or_else(|err| {
                    warn!("settings: metaserver settings were not loaded: {err}");
                    mandrake_session::MetaserverSettings::default()
                });
        let resolved_metaserver = crate::metaserver::resolve_startup_plugin(
            &game_dir,
            args.metaserver_plugin.as_deref(),
            &saved_metaserver,
        );
        let metaserver = resolved_metaserver.as_deref();
        let front_end = engine_front_end(&game_dir, config.clone(), ui_filter, metaserver, seed)?;
        let start = Instant::now();
        let (tags, mut catalog) =
            build_menu_tags_and_catalog(&game_dir, metaserver, &args.disabled_plugins);
        let m3_in_m2_enabled = args.experimental_m3_maps_enabled();
        let mandrake_m3_dir = settings::mandrake_m3_dir_for_conf(args.conf.as_deref());
        let m3_in_m2_catalog = if m3_in_m2_enabled {
            let sources = mandrake_m3_dir
                .as_deref()
                .map(|dir| mandrake_m3_in_m2::discover_m3_assets(dir, args.m3_data.as_deref()))
                .unwrap_or_default();
            match mandrake_m3_in_m2::M3MapsetCatalog::build(sources) {
                Ok(m3_catalog) => {
                    if !m3_catalog.mapsets.is_empty() {
                        info!(
                            "menus: indexed {} Myth III virtual mapset(s)",
                            m3_catalog.mapsets.len()
                        );
                        catalog.append_m3_mapsets(&m3_catalog);
                    } else {
                        info!("menus: Myth III maps in Myth II enabled, no Myth III assets found");
                    }
                    Some(m3_catalog)
                }
                Err(e) => {
                    warn!("menus: failed to index Myth III assets: {e}");
                    None
                }
            }
        } else {
            None
        };
        if sound_preference_flags(&args.archive) & NO_MENU_MUSIC != 0 {
            catalog.menu_music.clear();
        }
        let path = settings::user_progress_path();
        let (progress, can_save) = read_progress(path.as_deref(), &game_dir);
        info!(
            "menus: {} campaigns and the player's progress in {} ms",
            catalog.campaigns.len(),
            start.elapsed().as_millis()
        );
        let mut menu = Self::with(front_end, catalog, progress);
        menu.session
            .set_plugin_auto_fetch(args.plugins_settings.auto_fetch);
        if m3_in_m2_enabled {
            menu.session.set_m3_in_m2(true, m3_in_m2_catalog.clone());
        }
        menu.m3_in_m2_enabled = m3_in_m2_enabled;
        menu.mandrake_m3_dir = mandrake_m3_dir;
        menu.m3_in_m2_catalog = m3_in_m2_catalog;
        menu.sound = MenuSound::new_with_metaserver(
            audio.clone().map(|l| l.audio),
            game_dir.clone(),
            config.menu_art.plugin_name().map(str::to_owned),
            resolved_metaserver.clone(),
            seed,
        )
        .into_async();
        menu.audio = audio;
        menu.menu_filter = ui_filter.unwrap_or_else(|| config.menu_filter.into());
        menu.config = config
            .with_cutscene_filter(args.cutscene_filter)
            .with_cutscene_hd(args.cutscene_hd.map(|hd| hd == crate::args::CutsceneHd::On));
        menu.game_dir = game_dir;
        menu.metaserver_plugin = resolved_metaserver;
        menu.seed = seed;
        menu.disabled_plugins = args.disabled_plugins.clone();
        menu.progress_path = path.filter(|_| can_save);
        menu.script = args
            .session_script
            .iter()
            .copied()
            .filter(|s| !args.metaserver_startup_requested() || *s != ScriptStep::Intro)
            .collect();
        menu.tags = Some(tags);
        {
            let cli_host =
                crate::metaserver::normalize_cli_host_override(args.metaserver_host.as_deref());
            let ms_config = crate::metaserver::discover_metaserver_config(
                &menu.game_dir,
                saved_metaserver,
                menu.metaserver_plugin.clone(),
                cli_host.as_deref(),
            );
            menu.cli_metaserver_host = cli_host;
            menu.session.set_metaserver_config(ms_config);
            menu.front_end
                .set_metaserver_settings(menu.session.metaserver_settings().cloned());
            let initial_net =
                settings::load_user_net_settings_with_persist(Some(&menu.game_dir), persist)
                    .unwrap_or_else(|err| {
                        warn!("settings: net profile was not loaded: {err}");
                        settings::net_defaults()
                    });
            menu.set_metaserver_host_port(initial_net.port);
            menu.set_metaserver_game_name(crate::metaserver::default_metaserver_game_name(
                &initial_net,
            ));
        }
        menu.after_session();
        if let (true, Some(save)) = (args.session, &args.replay)
            && is_saved_game(save)
        {
            walk_to_save(&mut menu, save)?;
        } else if let (true, Some(film)) = (args.session, &args.replay) {
            walk_to_film(&mut menu, film)?;
        } else if args.session {
            let mesh = args
                .play
                .as_deref()
                .and_then(|name| MeshQuery::from_arg(name).id)
                .ok_or_else(|| anyhow::anyhow!("--session: --play takes a mesh's four letters"))?;
            walk_to_level(&mut menu.session, mesh, args.difficulty)?;
        }
        Ok(menu)
    }

    fn with(front_end: Box<dyn WindowFrontEnd>, catalog: Catalog, progress: Progress) -> Self {
        Self {
            session: Session::new(catalog, progress),
            front_end,
            events: Vec::new(),
            event_buf: Vec::new(),
            wheel_notches: WheelNotches::default(),
            clock: Instant::now(),
            timeouts: SurfaceTimeoutLog::default(),
            sound: MenuSound::new(None, PathBuf::new(), None, 0),
            fade: None,
            config: InterfaceConfig::defaults(),
            game_dir: PathBuf::new(),
            metaserver_plugin: None,
            seed: 0,
            disabled_plugins: Vec::new(),
            pending_clicked_urls: Vec::new(),
            progress_path: None,
            script: VecDeque::new(),
            fail_next_load: false,
            budget_frames: 0,
            shift_held: false,
            ctrl_held: false,
            front_end_dirty: false,
            tags: None,
            on_menu: false,
            front_end_on_briefing: false,
            briefing_drawn: false,
            cutscene: None,
            audio: None,
            menu_filter: InterfaceFilter::default(),
            m3_in_m2_enabled: false,
            mandrake_m3_dir: None,
            m3_in_m2_catalog: None,
            m3_preview_cache: RefCell::new(HashMap::new()),
            menu_console: crate::dev_console::DevConsole::new(),
            console_renderer: crate::dev_console::DevConsoleRenderer::new(),
            console_overlay: None,
            score_reported_for_match: false,
            cli_metaserver_host: None,
        }
    }

    fn cached_m3_preview(
        &self,
        catalog: &mandrake_m3_in_m2::M3MapsetCatalog,
        mapset: &mandrake_m3_in_m2::M3MapsetEntry,
        mesh: FourCC,
    ) -> Option<mandrake_session::PreviewImage> {
        let key = (mapset.plugin.checksum, mesh);
        if let Some(cached) = self.m3_preview_cache.borrow().get(&key) {
            return cached.clone();
        }
        let decoded = catalog
            .decode_map_preview_rgba(mapset, mesh)
            .map(mandrake_session::PreviewImage::from);
        self.m3_preview_cache
            .borrow_mut()
            .insert(key, decoded.clone());
        decoded
    }

    pub(super) fn list_films(&mut self) {
        let Some(tags) = &self.tags else {
            self.session.game_event(GameEvent::FilmsListed(
                mandrake_session::FilmFolder::default(),
            ));
            return;
        };
        let started = Instant::now();
        let folder = mandrake_session::films::list_folder_with_m3_preview(
            &self.game_dir,
            tags,
            self.m3_in_m2_enabled,
            self.m3_in_m2_catalog.as_ref(),
            |cat, mapset, mesh| self.cached_m3_preview(cat, mapset, mesh),
        );
        debug!(
            "menus: {} films in {} ms",
            folder.films.len(),
            started.elapsed().as_millis()
        );
        self.front_end_dirty = true;
        self.session.game_event(GameEvent::FilmsListed(folder));
    }

    pub(super) fn describe_net_game(&self, game: &mut mandrake_session::FilmGame) {
        if let Some(tags) = &self.tags {
            mandrake_session::films::FilmTags::new(tags).look_up_with_m3_preview(
                game,
                self.m3_in_m2_enabled,
                self.m3_in_m2_catalog.as_ref(),
                |cat, mapset, mesh| self.cached_m3_preview(cat, mapset, mesh),
            );
        }
    }

    pub(super) fn game_dir(&self) -> &Path {
        &self.game_dir
    }

    pub(super) fn set_plugin_auto_fetch(&mut self, enabled: bool) {
        self.session.set_plugin_auto_fetch(enabled);
    }

    pub(super) fn m3_download_context(
        &self,
    ) -> Option<crate::net_game::download::M3DownloadContext> {
        if !self.m3_in_m2_enabled {
            return None;
        }
        let mandrake_dir = self.mandrake_m3_dir.as_ref()?;
        Some(crate::net_game::download::M3DownloadContext {
            m3_maps_dir: mandrake_dir.join(mandrake_m3_in_m2::M3_MAPS_SUBDIR),
            base: self
                .m3_in_m2_catalog
                .as_ref()
                .and_then(|c| c.sources.base.clone()),
            stock_mp_content_crc: self
                .m3_in_m2_catalog
                .as_ref()
                .and_then(|c| c.stock_mp_content_crc),
            catalog: self.m3_in_m2_catalog.clone(),
        })
    }

    pub(super) fn refresh_m3_in_m2_catalog(&mut self, explicit_m3_dir: Option<&Path>) {
        if !self.m3_in_m2_enabled {
            self.m3_preview_cache.borrow_mut().clear();
            self.m3_in_m2_catalog = None;
            self.session.set_m3_in_m2(false, None);
            return;
        }
        let Some(mandrake_dir) = self.mandrake_m3_dir.as_deref() else {
            return;
        };
        let sources = mandrake_m3_in_m2::discover_m3_assets(mandrake_dir, explicit_m3_dir);
        match mandrake_m3_in_m2::M3MapsetCatalog::build(sources) {
            Ok(m3_catalog) => {
                self.m3_preview_cache.borrow_mut().clear();
                self.session.set_m3_in_m2(true, Some(m3_catalog.clone()));
                self.m3_in_m2_catalog = Some(m3_catalog);
            }
            Err(e) => {
                warn!("menus: failed to refresh Myth III map catalog: {e}");
            }
        }
    }

    pub(super) fn metaserver_plugin(&self) -> Option<&str> {
        self.metaserver_plugin.as_deref()
    }

    pub(super) fn has_metaserver_screen(&self) -> bool {
        self.session.metaserver_screen().is_some()
    }

    pub(super) fn active_game_is_metaserver(&self) -> bool {
        self.session.active_game_is_metaserver()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn metaserver_game_host_port(&self, game_id: u32) -> Option<(String, u16)> {
        let mandrake_session::MetaserverScreen::Room(room) = self.session.metaserver_screen()?
        else {
            return None;
        };
        let game = room.game(game_id)?;
        if game.port == 0 || game.host_address.trim().is_empty() {
            return None;
        }
        Some((game.host_address.clone(), game.port))
    }

    pub(super) fn set_metaserver_host_port(&mut self, port: u16) {
        self.front_end.set_metaserver_host_port(port);
    }

    pub(super) fn set_metaserver_game_name(&mut self, name: mandrake_session::Text) {
        self.front_end.set_metaserver_game_name(name);
    }

    pub(super) fn set_metaserver_startup_target(
        &mut self,
        target: Option<mandrake_session::MetaserverStartupTarget>,
    ) {
        self.session.set_metaserver_startup_target(target);
    }

    pub(super) fn metaserver_settings(&self) -> Option<&mandrake_session::MetaserverSettings> {
        self.session.metaserver_settings()
    }

    pub(super) fn metaserver_active_host(&self) -> String {
        self.session
            .metaserver_config()
            .map(|c| c.active_endpoint().0)
            .unwrap_or_default()
    }

    pub(super) fn metaserver_action(
        &mut self,
        action: mandrake_session::MetaserverAction,
    ) -> Vec<Request> {
        self.front_end_dirty = true;
        self.session.metaserver_action(action);
        self.after_session();
        self.session.take_requests()
    }

    pub(super) fn metaserver_event(
        &mut self,
        event: mandrake_session::MetaserverSessionEvent,
    ) -> Vec<Request> {
        self.front_end_dirty = true;
        self.session.metaserver_event(event);
        self.after_session();
        self.session.take_requests()
    }

    pub(super) fn metaserver_tick(&mut self) {
        let now_ms = self.clock.elapsed().as_millis() as u64;
        self.session
            .metaserver_action(mandrake_session::MetaserverAction::Tick { now_ms });
    }

    pub(super) fn drain_metaserver_requests(&mut self) -> Vec<mandrake_session::MetaserverRequest> {
        self.session.drain_metaserver_requests()
    }

    pub(super) fn session_and_score_flag_mut(&mut self) -> (&mut Session, &mut bool) {
        (&mut self.session, &mut self.score_reported_for_match)
    }

    pub(super) fn mark_front_end_dirty(&mut self) {
        self.front_end_dirty = true;
    }

    pub(super) fn drain_clicked_urls(&mut self) -> Vec<mandrake_session::Text> {
        std::mem::take(&mut self.pending_clicked_urls)
    }

    pub(super) fn reload_metaserver_plugin(
        &mut self,
        plugin: Option<String>,
    ) -> anyhow::Result<()> {
        let interface = self.config.menu_art.plugin_name();
        self.front_end.reload_metaserver_tags(
            &self.game_dir,
            interface,
            plugin.as_deref(),
            self.seed,
        )?;
        let (tags, _catalog) =
            build_menu_tags_and_catalog(&self.game_dir, plugin.as_deref(), &self.disabled_plugins);
        self.tags = Some(tags);
        self.sound = MenuSound::new_with_metaserver(
            self.audio.clone().map(|l| l.audio),
            self.game_dir.clone(),
            interface.map(str::to_owned),
            plugin.clone(),
            self.seed,
        )
        .into_async();
        self.metaserver_plugin = plugin;
        self.front_end_dirty = true;
        Ok(())
    }

    pub(super) fn refresh_plugins(&mut self, args: &Args) -> Vec<mandrake_session::net::Plugin> {
        self.disabled_plugins = args.disabled_plugins.clone();
        self.m3_in_m2_enabled = args.experimental_m3_maps_enabled();
        self.mandrake_m3_dir = settings::mandrake_m3_dir_for_conf(args.conf.as_deref());
        let (tags, mut catalog) = build_menu_tags_and_catalog(
            &self.game_dir,
            self.metaserver_plugin.as_deref(),
            &self.disabled_plugins,
        );
        self.refresh_m3_in_m2_catalog(args.m3_data.as_deref());
        if sound_preference_flags(&args.archive) & NO_MENU_MUSIC != 0 {
            catalog.menu_music.clear();
        }
        self.tags = Some(tags);
        self.front_end.invalidate_plugin_art_cache();
        let interface = self.config.menu_art.plugin_name().map(str::to_owned);
        self.sound.stop();
        self.sound = MenuSound::new_with_metaserver(
            self.audio.as_ref().map(|l| l.audio.clone()),
            self.game_dir.clone(),
            interface,
            self.metaserver_plugin.clone(),
            self.seed,
        )
        .into_async();
        let installed = crate::app::shell_net::installed_plugins(&self.game_dir);
        self.session.refresh_plugins(catalog, installed.clone());
        self.list_films();
        self.list_saves();
        self.front_end_dirty = true;
        installed
    }

    pub(super) fn last_recording_name(&self) -> Vec<u8> {
        self.tags.as_ref().map_or_else(
            || b"Last Recording".to_vec(),
            |tags| mandrake_session::films::FilmTags::new(tags).last_recording_name(),
        )
    }

    pub(super) fn save_film(&mut self, name: &mandrake_session::Text) -> Vec<Request> {
        let last = self.last_recording_name();
        let saved = match mandrake_session::films::save_last_film(&self.game_dir, &last, &name.0) {
            Ok(file) => {
                info!("Save Film: {}", String::from_utf8_lossy(&file));
                Some(file)
            }
            Err(e) => {
                warn!("Save Film: {} wasn't saved: {e}", name.to_plain_utf8());
                None
            }
        };
        self.game_event(GameEvent::FilmSaved(saved))
    }

    pub(super) fn delete_film(&mut self, file_name: &[u8]) {
        let shown = String::from_utf8_lossy(file_name).into_owned();
        match mandrake_session::films::delete_film(&self.game_dir, file_name) {
            Ok(()) => info!("Delete Film: {shown}"),
            Err(e) => warn!("Delete Film: {shown} wasn't deleted: {e}"),
        }
    }

    pub(super) fn delete_save(&mut self, file_name: &[u8]) {
        let shown = String::from_utf8_lossy(file_name).into_owned();
        match mandrake_session::saves::delete_save(&self.game_dir, file_name) {
            Ok(()) => info!("Delete Saved Game: {shown}"),
            Err(e) => warn!("Delete Saved Game: {shown} wasn't deleted: {e}"),
        }
    }

    pub(super) fn rename_film(
        &mut self,
        file_name: &[u8],
        name: &mandrake_session::Text,
    ) -> Vec<Request> {
        let shown = String::from_utf8_lossy(file_name).into_owned();
        let now = match mandrake_session::films::rename_film(&self.game_dir, file_name, &name.0) {
            Ok(now) => {
                info!("Rename Film: {shown} is {}", String::from_utf8_lossy(&now));
                now
            }
            Err(e) => {
                warn!("Rename Film: {shown} wasn't renamed: {e}");
                file_name.to_vec()
            }
        };
        self.game_event(GameEvent::FilmRenamed(now))
    }

    pub(super) fn save_game(&mut self, name: &[u8], data: Option<Vec<u8>>) -> (bool, Vec<Request>) {
        let shown = String::from_utf8_lossy(name).into_owned();
        let written = match data {
            Some(data) => mandrake_session::saves::write_save(&self.game_dir, name, &data)
                .map_err(|e| e.to_string()),
            None => Err("this map isn't recorded".to_owned()),
        };
        let saved = match written {
            Ok(path) => {
                info!("Save Game: {}", path.display());
                let zone = mandrake_session::saves::LocalZone::system();
                self.tags.as_ref().and_then(|tags| {
                    mandrake_session::saves::read_save(
                        &path,
                        &mandrake_session::films::FilmTags::new(tags),
                        &zone,
                    )
                })
            }
            Err(e) => {
                warn!("Save Game: {shown} wasn't saved: {e}");
                None
            }
        };
        let ok = saved.is_some();
        (ok, self.game_event(GameEvent::GameSaved(saved)))
    }

    pub(super) fn quicksave_name(&mut self) -> Vec<u8> {
        let folder = self
            .tags
            .as_ref()
            .map(|tags| mandrake_session::saves::list_folder(&self.game_dir, tags))
            .unwrap_or_default();
        mandrake_session::saves::quicksave_name(&folder)
    }

    pub(super) fn list_saves(&mut self) {
        let Some(tags) = &self.tags else {
            self.session.game_event(GameEvent::SavesListed(
                mandrake_session::SaveFolder::default(),
            ));
            return;
        };
        let started = Instant::now();
        let folder = mandrake_session::saves::list_folder(&self.game_dir, tags);
        debug!(
            "menus: {} saves in {} ms",
            folder.saves.len(),
            started.elapsed().as_millis()
        );
        self.front_end_dirty = true;
        self.session.game_event(GameEvent::SavesListed(folder));
    }

    fn after_session(&mut self) {
        let on_menu = matches!(self.session.screen(), Screen::MainMenu(_));
        if on_menu && !self.on_menu {
            self.list_films();
            self.list_saves();
            let intro = !self.game_dir.as_os_str().is_empty()
                && cutscene::found(&self.game_dir, mandrake_session::INTRO_CUTSCENE);
            self.session.game_event(GameEvent::IntroFound(intro));
        }
        self.on_menu = on_menu;
    }

    pub(crate) fn for_budget(
        args: &Args,
        mesh: FourCC,
        which: BudgetOverlay,
    ) -> anyhow::Result<Self> {
        let mut menu = Self::new(
            &Args {
                session: false,
                session_script: Vec::new(),
                ..args.clone()
            },
            None,
        )?;
        menu.progress_path = None;
        let catalog = Catalog::from_tags(&CampaignTags::open_with_options(
            &menu.game_dir,
            args.metaserver_plugin.as_deref(),
            &args.disabled_plugins,
        ));
        menu.session = Session::new(catalog, Progress::default());
        walk_to_level(&mut menu.session, mesh, args.difficulty)?;
        menu.session.act(Action::BriefingDone);
        menu.session.game_event(GameEvent::Loaded);
        if which == BudgetOverlay::Paused {
            menu.session.act(Action::CloseHints);
            menu.session.act(Action::OpenPause);
        }
        menu.session.take_requests();
        Ok(menu)
    }

    pub(crate) fn budget_step(&mut self, size: (u32, u32), which: BudgetOverlay) -> bool {
        let ((w, h), (x, y)) = match which {
            BudgetOverlay::Hints if size.0 >= 660 && size.1 >= 450 => ((660, 450), (575, 404)),
            BudgetOverlay::Hints => ((440, 300), (383, 269)),
            BudgetOverlay::Paused => ((302, 192), (239, 166)),
        };
        let (x, y) = (size.0 as i32 / 2 - w / 2 + x, size.1 as i32 / 2 - h / 2 + y);
        self.budget_frames += 1;
        let press = self.budget_frames.is_multiple_of(15);
        let events: Vec<UiEvent> = if !press {
            Vec::new()
        } else if self.budget_frames % 30 == 15 {
            let down = UiEvent::Button {
                left: true,
                pressed: true,
            };
            vec![UiEvent::PointerMoved { x, y }, down]
        } else {
            let up = UiEvent::Button {
                left: true,
                pressed: false,
            };
            vec![UiEvent::PointerMoved { x: 0, y: 0 }, up]
        };
        let input = FrameInput {
            now_ms: self.clock.elapsed().as_millis() as u64,
            size,
            events: &events,
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        };
        let out = self.front_end.frame(&self.session.screen(), &input);
        debug_assert!(out.actions.is_empty(), "the press never completes");
        press
    }

    pub(super) fn game_event(&mut self, event: GameEvent) -> Vec<Request> {
        self.front_end_dirty = true;
        self.session.game_event(event);
        self.after_session();
        self.session.take_requests()
    }

    pub(super) fn overlay_open(&self) -> bool {
        matches!(self.session.screen(), Screen::Playing { overlay: Some(_) })
    }

    pub(super) fn hints_open(&self) -> bool {
        matches!(
            self.session.screen(),
            Screen::Playing {
                overlay: Some(Overlay::Hints(_))
            }
        )
    }

    pub(super) fn act(&mut self, action: Action) -> Vec<Request> {
        self.front_end_dirty = true;
        self.session.act(action);
        self.after_session();
        self.session.take_requests()
    }

    pub(super) fn over_the_game(&self) -> bool {
        !self.has_metaserver_screen() && matches!(self.session.screen(), Screen::Playing { .. })
    }

    pub(super) fn front_end(&mut self) -> &mut dyn mandrake_render::DrawInterface {
        self
    }

    pub(super) fn play_cutscene(&mut self, name: &str) -> Vec<Request> {
        self.sound.stop();
        self.cutscene = Cutscene::open(
            &self.game_dir,
            name,
            self.audio.clone(),
            self.config.cutscene_hd,
        );
        if self.cutscene.is_some() {
            return Vec::new();
        }
        self.game_event(GameEvent::CutsceneOver)
    }

    fn step_cutscene(&mut self) -> Vec<Request> {
        let Some(film) = &mut self.cutscene else {
            return Vec::new();
        };
        film.update(Instant::now());
        if !film.is_over() {
            return Vec::new();
        }
        self.cutscene = None;
        self.game_event(GameEvent::CutsceneOver)
    }

    pub(super) fn stop_sound(&mut self) {
        self.sound.stop();
    }

    pub(super) fn handle_console_wheel(&mut self, delta: winit::event::MouseScrollDelta) -> bool {
        if !self.menu_console.is_open() {
            return false;
        }
        let notches = self.wheel_notches.push(delta);
        if notches != 0 {
            self.menu_console.handle_mouse_wheel(notches);
        }
        true
    }

    pub(super) fn has_active_text_input(&self) -> bool {
        self.front_end.has_active_text_input()
    }

    pub(super) fn cancel_pointer_tracking(&mut self) {
        self.events.push(UiEvent::PointerMoved { x: -1, y: -1 });
        self.events.push(UiEvent::Button {
            left: true,
            pressed: false,
        });
        self.front_end_dirty = true;
    }

    pub(super) fn sync_menu_console_initial(&mut self, host: &ShellHost) {
        use crate::dev_console::CvarValue;
        use crate::dev_console::host_common::{
            fps_cap_to_cvar, sampling_to_cvar, sprite_filter_to_cvar, sync_ao_cvars,
            sync_audio_cvars, sync_camera_cvars, sync_stream_cvars, water_mode_to_cvar,
        };

        let initial_fps_cap = crate::startup::fps_cap_wanted(&host.args).0;
        let zoom = match host.ui_mode {
            crate::ui_scale::UiScaleMode::Zoom(z) => z,
            _ => 100,
        };
        let night = host
            .args
            .night_brightness
            .unwrap_or(crate::lighting::NIGHT_BRIGHTNESS_DEFAULT);
        let r = &mut self.menu_console.registry;
        r.sync_initial("display.night_brightness", CvarValue::Int(i32::from(night)));
        r.sync_initial("display.ui_zoom", CvarValue::Int(i32::from(zoom)));
        r.sync_initial("display.fps_cap", fps_cap_to_cvar(initial_fps_cap));
        r.sync_initial(
            "display.frame_budget",
            CvarValue::Bool(host.args.frame_budget.is_some()),
        );
        r.sync_initial(
            "render.sampling",
            CvarValue::enum_val(
                sampling_to_cvar(host.view.sampling),
                crate::dev_console::cvar::SAMPLING_CHOICES,
            ),
        );
        r.sync_initial(
            "render.sprites",
            CvarValue::enum_val(
                sprite_filter_to_cvar(host.view.sprite_filter),
                crate::dev_console::cvar::SPRITE_FILTER_CHOICES,
            ),
        );
        r.sync_initial(
            "render.lighting",
            CvarValue::Bool(host.args.lighting != Some(crate::args::Lighting::Off)),
        );
        r.sync_initial(
            "render.fog",
            CvarValue::Bool(host.args.fog != Some(crate::args::Fog::Off)),
        );
        r.sync_initial(
            "render.water",
            CvarValue::enum_val(
                water_mode_to_cvar(host.view.water, &host.view.water_maps),
                crate::dev_console::cvar::WATER_CHOICES,
            ),
        );
        if let Some(shore_waves) = host.view.water_shore_waves {
            r.sync_initial("water.shore_waves", CvarValue::Float(shore_waves));
        }
        r.sync_initial(
            "render.fire",
            CvarValue::enum_val(
                if host.view.fire.is_enhanced() {
                    "enhanced"
                } else {
                    "off"
                },
                crate::dev_console::cvar::FIRE_CHOICES,
            ),
        );
        sync_ao_cvars(r, host.view.ao_config);
        r.sync_initial(
            "render.resolution_scale",
            CvarValue::Float(host.view.resolution_scale),
        );
        let link = host.audio.as_ref().map(crate::audio_out::AudioOutput::link);
        sync_audio_cvars(
            r,
            link.as_ref(),
            host.args.sound_3d_enabled(),
            host.args.hrtf_enabled(),
            host.args.reverb_mode(),
        );
        sync_camera_cvars(r, &host.controls.options);
        sync_stream_cvars(r, host.view.async_streaming, host.view.stream_budget_mb);
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn briefing_preload_game(&self) -> Option<mandrake_session::GameStart> {
        (!self.fail_next_load)
            .then(|| self.session.briefing_preload_game())
            .flatten()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn awaiting_first_briefing_frame(&self) -> bool {
        matches!(self.session.screen(), Screen::Briefing(_)) && !self.briefing_drawn
    }

    pub(super) fn save_progress(&self, progress: &Progress) {
        let Some(path) = &self.progress_path else {
            return;
        };
        if let Err(e) = settings::save_progress(path, &self.game_dir, &progress.to_text()) {
            warn!("progress: {}: {e}", path.display());
        }
    }

    pub(super) fn has_input(&self) -> bool {
        self.has_metaserver_screen()
            || (self.session.front_end_has_input() && !self.modeless_open())
    }

    pub(super) fn modeless_open(&self) -> bool {
        self.cutscene.is_none()
            && matches!(
                self.session.screen(),
                Screen::Playing {
                    overlay: Some(Overlay::UnitTrading(_))
                }
            )
    }

    pub(super) fn modeless_rect(&self) -> Option<[i32; 4]> {
        self.modeless_open()
            .then(|| self.front_end.modeless_rect())
            .flatten()
    }

    pub(super) fn window_event(&mut self, event: &WindowEvent, held: ModifiersState) {
        if let Some(film) = &mut self.cutscene {
            if cutscene::is_skip(event) {
                film.skip();
            }
            return;
        }
        if let WindowEvent::KeyboardInput { event: key, .. } = event {
            key_events(
                key.physical_key,
                key.state == ElementState::Pressed,
                key.repeat,
                key.text.as_deref(),
                held,
                &mut self.events,
            );
        } else {
            push_ui_event(event, &mut self.wheel_notches, &mut self.events);
        }
    }

    fn run_front_end(
        &mut self,
        size: (u32, u32),
        now_ms: u64,
        shift_held: bool,
        ctrl_held: bool,
        on_before_quit_to_menu: &mut impl FnMut(&mut Self),
    ) {
        self.event_buf.clear();
        std::mem::swap(&mut self.events, &mut self.event_buf);
        let input = FrameInput {
            now_ms,
            size,
            events: &self.event_buf,
            sound_busy: self.sound.busy(),
            shift_held,
            ctrl_held,
        };
        let on_briefing = matches!(self.session.screen(), Screen::Briefing(_));
        if !on_briefing {
            self.briefing_drawn = false;
        }
        self.front_end_on_briefing = on_briefing;
        match self.session.screen() {
            Screen::Briefing(briefing) => self.sound.set_plugins(&briefing.art_plugins),
            Screen::Postgame(postgame) => self.sound.set_plugins(&postgame.art_plugins),
            _ => {}
        }
        self.front_end
            .set_metaserver_settings(self.session.metaserver_settings().cloned());
        let out = self.front_end.frame_with_metaserver_and_fetch(
            &self.session.screen(),
            self.session.metaserver_screen().as_ref(),
            self.session.plugin_fetch_modal(),
            &input,
        );
        self.event_buf.clear();
        for action in out.actions {
            log_menu_action(&action);
            if action == Action::QuitToMenu {
                on_before_quit_to_menu(self);
            }
            self.session.act(action);
        }
        for action in out.metaserver_actions {
            log_metaserver_action(&action);
            crate::metaserver::note_metaserver_action_for_cli_override(
                &action,
                &mut self.cli_metaserver_host,
            );
            self.session.metaserver_action(action);
        }
        self.pending_clicked_urls.extend(out.clicked_urls);
        for cue in out.sounds {
            self.sound.cue(cue, now_ms);
        }
    }

    #[cfg(test)]
    pub(super) fn step(
        &mut self,
        size: (u32, u32),
        shift_held: bool,
        ctrl_held: bool,
        tick: Option<u32>,
    ) -> Vec<Request> {
        self.step_with_quit_hook(size, shift_held, ctrl_held, tick, |_| {})
    }

    pub(super) fn step_with_quit_hook(
        &mut self,
        size: (u32, u32),
        shift_held: bool,
        ctrl_held: bool,
        tick: Option<u32>,
        mut on_before_quit_to_menu: impl FnMut(&mut Self),
    ) -> Vec<Request> {
        self.shift_held = shift_held;
        self.ctrl_held = ctrl_held;
        self.front_end_dirty = false;
        let mut film_requests = self.step_cutscene();
        let now_ms = self.clock.elapsed().as_millis() as u64;
        self.sound.update(now_ms);
        if !matches!(self.session.screen(), Screen::Postgame(_)) {
            self.sound.end_ambient();
        }
        self.run_front_end(
            size,
            now_ms,
            shift_held,
            ctrl_held,
            &mut on_before_quit_to_menu,
        );
        self.run_script(tick, &mut on_before_quit_to_menu);
        if let Some(action) = answer_to_unbuilt_screen(&self.session.screen()) {
            info!("menu: {action:?}: this screen has no dialog yet");
            self.session.act(action);
            self.front_end_dirty = true;
        }
        self.after_session();
        if !matches!(self.session.screen(), Screen::Briefing(_)) {
            self.briefing_drawn = false;
        }
        film_requests.extend(self.session.take_requests());
        film_requests
    }

    fn run_script(
        &mut self,
        tick: Option<u32>,
        on_before_quit_to_menu: &mut impl FnMut(&mut Self),
    ) {
        let Some(&step) = self.script.front() else {
            return;
        };
        if step == ScriptStep::FailNextLoad {
            self.script.pop_front();
            self.fail_next_load = true;
            return;
        }
        let at = |from: u32| tick.is_some_and(|tick| tick >= from);
        let actions: &[Action] = match (self.session.screen(), step) {
            (Screen::MainMenu(_), ScriptStep::Tutorial) => &[Action::Tutorial],
            (Screen::MainMenu(_), ScriptStep::Quit) => &[Action::Quit],
            (Screen::MainMenu(_), ScriptStep::Intro) => &[Action::ReplayIntro],
            (Screen::Postgame(_), ScriptStep::Restart) => &[Action::RestartLevel],
            (Screen::Postgame(_), ScriptStep::Next) => &[Action::NextLevel],
            (Screen::Postgame(_), ScriptStep::Skip) => &[Action::SkipLevel],
            (Screen::Postgame(_), ScriptStep::Menu) => &[Action::QuitToMenu],
            (Screen::FilmReport(_), ScriptStep::Menu) => &[Action::CloseReport],
            (Screen::Playing { overlay: None }, ScriptStep::Pause(t)) if at(t) => {
                &[Action::OpenPause]
            }
            (Screen::Playing { overlay: None }, ScriptStep::PauseRestart(t)) if at(t) => {
                &[Action::OpenPause, Action::RestartLevel]
            }
            (Screen::Playing { overlay: None }, ScriptStep::PauseQuit(t)) if at(t) => {
                &[Action::OpenPause, Action::QuitToMenu]
            }
            (Screen::Playing { overlay: None }, ScriptStep::PauseResume(t)) if at(t) => {
                &[Action::OpenPause, Action::Resume]
            }
            _ => return,
        };
        info!("--session-script: {step:?}");
        self.script.pop_front();
        for action in actions {
            if *action == Action::QuitToMenu {
                on_before_quit_to_menu(self);
            }
            self.session.act(action.clone());
        }
        self.front_end_dirty = true;
    }

    pub(super) fn draw(&mut self, gpu: &ShellGpu, fade: f32) {
        let Some(frame) = acquire_surface(
            &gpu.surface,
            &gpu.device,
            &gpu.surface_config,
            &mut self.timeouts,
        ) else {
            return;
        };
        let format = crate::window_surface::SurfaceFormats::of(&gpu.surface_config).interface;
        let target = window_surface::frame_texture(gpu.canvas.as_ref(), &frame);
        let view = target.create_view(&wgpu::TextureViewDescriptor {
            format: Some(format),
            ..Default::default()
        });
        let size = (gpu.surface_config.width, gpu.surface_config.height);
        let submitted = self.encode(&gpu.device, &gpu.queue, &view, format, size, fade);
        let present = gpu.canvas.as_ref().map(|canvas| {
            let mut encoder = gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Front End Canvas Encoder"),
                });
            window_surface::present_canvas(Some(canvas), &mut encoder, &frame);
            encoder.finish()
        });
        gpu.queue.submit(std::iter::once(submitted).chain(present));
        gpu.queue.present(frame);
    }

    fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        fade: f32,
    ) -> wgpu::CommandBuffer {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Menu Frame"),
        });
        clear_target(&mut encoder, target, wgpu::Color::BLACK, "Menu Clear");
        match &mut self.cutscene {
            Some(film) => film.draw(
                device,
                queue,
                &mut encoder,
                target,
                format,
                size,
                self.config.cutscene_filter.into(),
            ),
            None => DrawInterface::draw(
                self,
                &mut InterfaceFrame {
                    device,
                    queue,
                    encoder: &mut encoder,
                    target,
                    format,
                    size,
                },
            ),
        }
        if fade > 0.0 {
            self.fade
                .get_or_insert_with(|| mandrake_render::ScreenFade::new(device, format))
                .encode(&mut encoder, target, fade);
        }
        if !self.over_the_game() && self.menu_console.is_open() {
            let Self {
                front_end,
                console_overlay,
                console_renderer,
                menu_console,
                clock,
                ..
            } = self;
            let font = front_end.font();
            let locale = front_end.locale();
            let overlay = console_overlay.get_or_insert_with(|| {
                mandrake_render::overlay::OverlayRenderer::new(device, format)
            });
            console_renderer.update(
                overlay,
                device,
                queue,
                size.0 as i32,
                size.1 as i32,
                0,
                menu_console,
                crate::dev_console::ConsoleStatus::new("Myth II", "menu"),
                font,
                locale,
            );
            let elapsed_ms = clock.elapsed().as_millis() as u64;
            let draws = console_renderer.draws(
                menu_console,
                crate::dev_console::DevConsole::cursor_blink_visible(elapsed_ms),
            );
            overlay.encode(device, queue, &mut encoder, target, size, &draws);
        }
        encoder.finish()
    }

    fn sync_front_end(&mut self, size: (u32, u32)) {
        if !self.front_end_dirty {
            return;
        }
        self.front_end_dirty = false;
        let now_ms = self.clock.elapsed().as_millis() as u64;
        self.run_front_end(size, now_ms, self.shift_held, self.ctrl_held, &mut |_| {});
    }
    fn mark_frame_drawn(&mut self) {
        if self.front_end_on_briefing && self.cutscene.is_none() {
            self.briefing_drawn = true;
        }
    }
}

impl DrawInterface for Menu {
    fn draw(&mut self, frame: &mut InterfaceFrame<'_>) {
        self.sync_front_end(frame.size);
        self.front_end.draw(frame);
        self.mark_frame_drawn();
    }
}

pub(crate) struct OwnPauseDialog {
    front_end: Box<dyn WindowFrontEnd>,
    events: Vec<UiEvent>,
    event_buf: Vec<UiEvent>,
    wheel_notches: WheelNotches,
    clock: Instant,
    data: Option<mandrake_session::Paused>,
    pub(crate) held: ModifiersState,
    pub(crate) cursor_in_window: bool,
}

impl OwnPauseDialog {
    pub(crate) fn new(args: &Args) -> anyhow::Result<Self> {
        let config = crate::interface_config::load(args.conf.as_deref(), args.headless)
            .with_menu_art(args.menu_art.clone());
        let game_dir = args
            .archive
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| anyhow::anyhow!("--archive {:?} has no game folder", args.archive))?;
        let ui_filter = args.ui_filter.map(Into::into);
        Ok(Self {
            front_end: engine_front_end(
                game_dir,
                config,
                ui_filter,
                args.metaserver_plugin.as_deref(),
                0,
            )?,
            events: Vec::new(),
            event_buf: Vec::new(),
            wheel_notches: WheelNotches::default(),
            clock: Instant::now(),
            data: None,
            held: ModifiersState::empty(),
            cursor_in_window: true,
        })
    }

    pub(crate) fn is_open(&self) -> bool {
        self.data.is_some()
    }

    pub(crate) fn open(&mut self, data: mandrake_session::Paused) {
        self.events.clear();
        self.wheel_notches.clear();
        self.data = Some(data);
    }

    pub(crate) fn close(&mut self, size: (u32, u32)) {
        self.data = None;
        self.events.clear();
        self.wheel_notches.clear();
        let screen = Screen::Playing { overlay: None };
        self.frame(&screen, size);
    }

    pub(crate) fn window_event(&mut self, event: &WindowEvent) {
        if let WindowEvent::ModifiersChanged(modifiers) = event {
            self.held = modifiers.state();
        } else if let WindowEvent::KeyboardInput { event: key, .. } = event {
            key_events(
                key.physical_key,
                key.state == ElementState::Pressed,
                key.repeat,
                key.text.as_deref(),
                self.held,
                &mut self.events,
            );
        } else {
            push_ui_event(event, &mut self.wheel_notches, &mut self.events);
        }
    }

    pub(crate) fn step(&mut self, size: (u32, u32)) -> Vec<Action> {
        let Some(data) = self.data.take() else {
            return Vec::new();
        };
        let screen = Screen::Playing {
            overlay: Some(Overlay::Paused(&data)),
        };
        let actions = self.frame(&screen, size);
        self.data = Some(data);
        actions
    }

    fn frame(&mut self, screen: &Screen<'_>, size: (u32, u32)) -> Vec<Action> {
        self.event_buf.clear();
        std::mem::swap(&mut self.events, &mut self.event_buf);
        let input = FrameInput {
            now_ms: self.clock.elapsed().as_millis() as u64,
            size,
            events: &self.event_buf,
            sound_busy: false,
            shift_held: false,
            ctrl_held: false,
        };
        let actions = self.front_end.frame(screen, &input).actions;
        self.event_buf.clear();
        actions
    }

    pub(crate) fn front_end(&mut self) -> &mut dyn DrawInterface {
        &mut *self.front_end
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use mandrake_session::FrameOutput;
    use std::cell::RefCell;
    use std::rc::Rc;
    use winit::event::{DeviceId, MouseScrollDelta};

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum FrontEndCall {
        Frame(String),
        Draw,
    }

    #[derive(Default)]
    struct Seen {
        shift: Vec<bool>,
        sizes: Vec<(u32, u32)>,
        events: Vec<UiEvent>,
        answers: Vec<Action>,
        calls: Vec<FrontEndCall>,
        metaserver_host_port: Option<u16>,
        metaserver_game_name: Option<mandrake_session::Text>,
    }
    struct Fake(Rc<RefCell<Seen>>);
    impl FrontEnd for Fake {
        fn frame(&mut self, screen: &Screen<'_>, input: &FrameInput<'_>) -> FrameOutput {
            let screen_name = match screen {
                Screen::Loading(_) => "loading",
                Screen::Playing {
                    overlay: Some(Overlay::Hints(_)),
                } => "hints",
                Screen::Playing { .. } => "playing",
                _ => "other",
            };
            let mut seen = self.0.borrow_mut();
            seen.calls
                .push(FrontEndCall::Frame(screen_name.to_string()));
            seen.shift.push(input.shift_held);
            seen.sizes.push(input.size);
            seen.events.extend_from_slice(input.events);
            FrameOutput {
                actions: std::mem::take(&mut seen.answers),
                sounds: Vec::new(),
            }
        }
    }
    impl DrawInterface for Fake {
        fn draw(&mut self, _frame: &mut InterfaceFrame<'_>) {
            self.0.borrow_mut().calls.push(FrontEndCall::Draw);
        }
    }
    impl WindowFrontEnd for Fake {
        fn set_metaserver_host_port(&mut self, port: u16) {
            self.0.borrow_mut().metaserver_host_port = Some(port);
        }

        fn set_metaserver_game_name(&mut self, name: mandrake_session::Text) {
            self.0.borrow_mut().metaserver_game_name = Some(name);
        }
    }

    fn menu() -> (Menu, Rc<RefCell<Seen>>) {
        let seen = Rc::new(RefCell::new(Seen::default()));
        let menu = Menu::with(
            Box::new(Fake(seen.clone())),
            Catalog::default(),
            Progress::default(),
        );
        (menu, seen)
    }

    #[test]
    fn budget_step_centers_click_for_screen_size() {
        let (mut m, seen) = menu();
        for _ in 0..15 {
            m.budget_step((1920, 1080), BudgetOverlay::Hints);
        }
        let pointer = seen
            .borrow()
            .events
            .iter()
            .find_map(|e| match *e {
                UiEvent::PointerMoved { x, y } => Some((x, y)),
                _ => None,
            })
            .expect("pointer event at frame 15");
        assert_eq!(pointer, (1205, 719));

        let (mut m, seen) = menu();
        for _ in 0..15 {
            m.budget_step((800, 600), BudgetOverlay::Hints);
        }
        let pointer = seen
            .borrow()
            .events
            .iter()
            .find_map(|e| match *e {
                UiEvent::PointerMoved { x, y } => Some((x, y)),
                _ => None,
            })
            .expect("pointer event at frame 15");
        assert_eq!(pointer, (645, 479));

        let (mut m, seen) = menu();
        for _ in 0..15 {
            m.budget_step((640, 480), BudgetOverlay::Hints);
        }
        let pointer = seen
            .borrow()
            .events
            .iter()
            .find_map(|e| match *e {
                UiEvent::PointerMoved { x, y } => Some((x, y)),
                _ => None,
            })
            .expect("pointer event at frame 15");
        assert_eq!(pointer, (483, 359));
    }

    #[test]
    fn quit_asks_the_shell_to_leave() {
        let (mut menu, seen) = menu();
        assert!(menu.has_input());
        assert_eq!(menu.step((800, 600), false, false, None), []);
        seen.borrow_mut().answers.push(Action::Quit);
        assert_eq!(menu.step((800, 600), false, false, None), [Request::Exit]);
    }

    #[test]
    fn new_game_opens() {
        let (mut menu, seen) = menu();
        seen.borrow_mut().answers.push(Action::NewGame {
            all_levels: true,
            include_secret: false,
        });
        assert_eq!(menu.step((800, 600), true, false, None), []);
        assert!(matches!(menu.session.screen(), Screen::NewGame(_)));
    }

    #[test]
    fn front_end_syncs_before_drawing_when_screen_transitions_mid_frame() {
        let seen = Rc::new(RefCell::new(Seen::default()));
        let catalog = Catalog {
            levels: vec![mandrake_session::catalog::Level::new(
                mandrake_session::rules::TUTORIAL,
            )],
            ..Catalog::default()
        };
        let mut menu = Menu::with(Box::new(Fake(seen.clone())), catalog, Progress::default());
        seen.borrow_mut().answers.push(Action::Tutorial);
        let _ = menu.step((800, 600), false, false, None);
        assert!(matches!(menu.session.screen(), Screen::Loading(_)));

        let _ = menu.step((800, 600), false, false, None);
        assert_eq!(
            seen.borrow().calls.last(),
            Some(&FrontEndCall::Frame("loading".to_string()))
        );
        assert!(!menu.front_end_dirty);

        menu.game_event(GameEvent::Loaded);
        assert!(menu.hints_open());
        assert!(menu.overlay_open());
        assert!(menu.front_end_dirty);

        if let Some((device, queue)) = crate::tests::test_gpu() {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 800,
                    height: 600,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let target = texture.create_view(&Default::default());
            let mut encoder = device.create_command_encoder(&Default::default());
            let mut frame = InterfaceFrame {
                device: &device,
                queue: &queue,
                encoder: &mut encoder,
                target: &target,
                format: wgpu::TextureFormat::Bgra8Unorm,
                size: (800, 600),
            };
            menu.front_end().draw(&mut frame);
            assert!(!menu.front_end_dirty);

            let calls = &seen.borrow().calls;
            let len = calls.len();
            assert!(len >= 2);
            assert_eq!(calls[len - 2], FrontEndCall::Frame("hints".to_string()));
            assert_eq!(calls[len - 1], FrontEndCall::Draw);
        } else {
            menu.sync_front_end((800, 600));
            assert!(!menu.front_end_dirty);
            assert_eq!(
                seen.borrow().calls.last(),
                Some(&FrontEndCall::Frame("hints".to_string()))
            );
        }
    }

    #[test]
    fn the_script_waits_for_its_screen_and_its_tick() {
        let (mut menu, seen) = menu();
        menu.script = [ScriptStep::PauseQuit(5), ScriptStep::Quit]
            .into_iter()
            .collect();
        assert_eq!(menu.step((800, 600), false, false, None), []);
        seen.borrow_mut().answers.push(Action::Tutorial);
        menu.step((800, 600), false, false, None);
        assert_eq!(
            menu.game_event(GameEvent::Loaded).first(),
            Some(&Request::BeginPlay)
        );
        menu.act(Action::CloseHints);
        menu.step((800, 600), false, false, Some(4));
        assert_eq!(menu.script.len(), 2);
        let requests = menu.step((800, 600), false, false, Some(5));
        assert_eq!(requests, [Request::SetPaused(true), Request::DropGame]);
        assert_eq!(menu.step((800, 600), false, false, None), [Request::Exit]);
    }

    #[test]
    fn progress_that_wont_read_isnt_saved_over() {
        let dir = std::env::temp_dir().join(format!("m2-menu-progress-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("progress.txt");
        let game = dir.join("no game");
        assert_eq!(
            read_progress(Some(&path), &game),
            (Progress::default(), true)
        );
        std::fs::write(&path, "difficulty hard\n").unwrap();
        assert!(!read_progress(Some(&path), &game).1);
        std::fs::create_dir(path.with_extension("dir")).unwrap();
        assert!(!read_progress(Some(&path.with_extension("dir")), &game).1);
        assert_eq!(read_progress(None, &game), (Progress::default(), false));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_live_shift_and_the_size_reach_the_front_end() {
        let (mut menu, seen) = menu();
        menu.step((1920, 1080), false, false, None);
        menu.step((1920, 1080), true, false, None);
        assert_eq!(seen.borrow().shift, [false, true]);
        assert_eq!(seen.borrow().sizes[1], (1920, 1080));
    }

    #[test]
    fn window_events_are_queued_in_window_pixels_until_the_frame() {
        let (mut menu, seen) = menu();
        let device_id = DeviceId::dummy();
        for event in [
            WindowEvent::CursorMoved {
                device_id,
                position: winit::dpi::PhysicalPosition::new(844.75, 298.5),
            },
            WindowEvent::MouseInput {
                device_id,
                state: ElementState::Pressed,
                button: MouseButton::Left,
            },
            WindowEvent::MouseInput {
                device_id,
                state: ElementState::Released,
                button: MouseButton::Middle,
            },
            WindowEvent::MouseWheel {
                device_id,
                delta: MouseScrollDelta::LineDelta(0.0, -2.0),
                phase: winit::event::TouchPhase::Moved,
            },
        ] {
            menu.window_event(&event, ModifiersState::empty());
        }
        assert!(seen.borrow().events.is_empty());
        menu.step((3840, 2160), false, false, None);
        assert_eq!(
            seen.borrow().events,
            [
                UiEvent::PointerMoved { x: 844, y: 298 },
                UiEvent::Button {
                    left: true,
                    pressed: true
                },
                UiEvent::Wheel(-1),
            ]
        );
    }

    #[test]
    fn keys_carry_their_modifiers_and_only_plain_ones_type() {
        let key = |code, text, held| {
            let mut out = Vec::new();
            key_events(PhysicalKey::Code(code), true, false, text, held, &mut out);
            out
        };
        let alt_q = UiEvent::Key {
            key: UiKey::Char('q'),
            pressed: true,
            repeat: false,
            shift: false,
            alt: true,
        };
        assert_eq!(key(KeyCode::KeyQ, Some("q"), ModifiersState::ALT), [alt_q]);
        let shift_a = key(KeyCode::KeyA, Some("A"), ModifiersState::SHIFT);
        assert_eq!(shift_a[1], UiEvent::Text('A'));
        assert_eq!(
            key(KeyCode::Escape, Some("\u{1b}"), ModifiersState::empty()).len(),
            1
        );
        assert!(key(KeyCode::F1, None, ModifiersState::empty()).is_empty());
        assert_eq!(ui_key(KeyCode::NumpadEnter), Some(UiKey::Return));
    }

    fn write_synthetic_archive(path: &Path, archive_type: i16, tags: &[(FourCC, FourCC, Vec<u8>)]) {
        let header = mandrake_tag::SBMonoHeader {
            r#type: archive_type,
            version: 1,
            name: mandrake_tag::encode_c_string("synthetic"),
            description: [0; 64],
            entry_tag_count: 0,
            tag_list_count: tags.len() as u16,
            checksum: [0; 4],
            flags: 0,
            size: 0,
            header_checksum: [0; 4],
            padding: [0; 4],
            signature: mandrake_tag::SBMonoHeader::SIG_MTH2,
        };
        let mono_tags: Vec<mandrake_tag::MonolithTag> = tags
            .iter()
            .map(|(group, id, data)| mandrake_tag::MonolithTag {
                header: mandrake_tag::SBTagHeader {
                    identifier: 0,
                    flags: 0,
                    tag_type_idx: 0,
                    name: mandrake_tag::encode_c_string("tag"),
                    tag_type: *group,
                    tag_id: *id,
                    tag_data_offset: 0,
                    tag_data_size: 0,
                    user_data: 0,
                    version: 1,
                    destination: -1,
                    owner_index: -1,
                    signature: mandrake_tag::SBTagHeader::SIGNATURE,
                },
                data: data.clone(),
            })
            .collect();
        let bytes = mandrake_tag::write_monolith(&header, &[], &mono_tags).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn campaign_art_includes_active_interface_plugin_before_campaign_plugins() {
        let dir = std::env::temp_dir().join(format!(
            "m2-campaign-art-iface-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(dir.join("tags")).unwrap();
        std::fs::create_dir_all(dir.join("plugins")).unwrap();

        let art = FourCC(*b".256");
        let inge = FourCC(*b"inge");
        let shared = FourCC(*b"shrd");
        let iface_only = FourCC(*b"ifac");
        let mod_art = FourCC(*b"M&0n");

        write_synthetic_archive(
            &dir.join("tags/small install"),
            0,
            &[
                (art, inge, b"stock-inge".to_vec()),
                (art, shared, b"stock-shrd".to_vec()),
            ],
        );
        write_synthetic_archive(
            &dir.join("plugins/Custom Interface"),
            mandrake_tag::tag_files::TYPE_INTERFACE,
            &[
                (art, inge, b"iface-inge".to_vec()),
                (art, shared, b"iface-shrd".to_vec()),
                (art, iface_only, b"iface-only".to_vec()),
            ],
        );
        write_synthetic_archive(
            &dir.join("plugins/Campaign Mod"),
            mandrake_tag::tag_files::TYPE_PLUGIN,
            &[
                (art, shared, b"campaign-shrd".to_vec()),
                (art, mod_art, b"campaign-m0n".to_vec()),
            ],
        );

        let plugins = vec!["Campaign Mod".to_owned()];
        let cache = RefCell::new(None);
        assert_eq!(
            campaign_art(
                &dir,
                &cache,
                0,
                Some("Custom Interface"),
                None,
                &plugins,
                inge
            )
            .as_deref(),
            Some(b"iface-inge".as_slice())
        );
        assert_eq!(
            campaign_art(
                &dir,
                &cache,
                0,
                Some("Custom Interface"),
                None,
                &plugins,
                iface_only
            )
            .as_deref(),
            Some(b"iface-only".as_slice())
        );
        assert_eq!(
            campaign_art(
                &dir,
                &cache,
                0,
                Some("Custom Interface"),
                None,
                &plugins,
                shared
            )
            .as_deref(),
            Some(b"campaign-shrd".as_slice())
        );
        assert_eq!(
            campaign_art(
                &dir,
                &cache,
                0,
                Some("Custom Interface"),
                None,
                &plugins,
                mod_art
            )
            .as_deref(),
            Some(b"campaign-m0n".as_slice())
        );

        let no_iface_cache = RefCell::new(None);
        assert_eq!(
            campaign_art(&dir, &no_iface_cache, 0, None, None, &plugins, inge).as_deref(),
            Some(b"stock-inge".as_slice())
        );
        assert_eq!(
            campaign_art(&dir, &no_iface_cache, 0, None, None, &plugins, iface_only),
            None
        );
        assert_eq!(
            campaign_art(&dir, &no_iface_cache, 0, None, None, &plugins, mod_art).as_deref(),
            Some(b"campaign-m0n".as_slice())
        );

        write_synthetic_archive(
            &dir.join("plugins/Custom Metaserver"),
            mandrake_tag::tagset::TYPE_COMPONENT,
            &[(art, inge, b"meta-inge".to_vec())],
        );
        let meta_cache = RefCell::new(None);
        assert_eq!(
            campaign_art(
                &dir,
                &meta_cache,
                0,
                None,
                Some("Custom Metaserver"),
                &[],
                inge
            )
            .as_deref(),
            Some(b"meta-inge".as_slice())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn postgame_screen_sets_menu_sound_plugins() {
        use crate::audio_out::CallbackStats;
        use mandrake_audio::SharedAudio;
        use mandrake_session::catalog::{Campaign, Level, ListEntry};
        use mandrake_session::rules::{ENTRY_LISTED, ENTRY_SOLO};
        use mandrake_session::{GameEvent, PostgameReport, SoundCue, text::Text};
        use std::sync::Arc;

        let dir = std::env::temp_dir().join(format!(
            "m2-postgame-sound-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(dir.join("tags")).unwrap();
        std::fs::create_dir_all(dir.join("plugins")).unwrap();

        let perm_off = 0x40usize;
        let data_off = perm_off + 32;
        let data_size = 32 + 34;
        let mut soun = vec![0u8; data_off + data_size];
        soun[0..4].copy_from_slice(&1u32.to_be_bytes());
        soun[4..6].copy_from_slice(&2i16.to_be_bytes());
        soun[6..8].copy_from_slice(&0xffffu16.to_be_bytes());
        soun[8..10].copy_from_slice(&0x0100i16.to_be_bytes());
        soun[10..12].copy_from_slice(&0x0100i16.to_be_bytes());
        soun[14..16].copy_from_slice(&0x0100i16.to_be_bytes());
        soun[18..20].copy_from_slice(&(-2i16).to_be_bytes());
        soun[20..24].copy_from_slice(&(data_off as u32).to_be_bytes());
        soun[24..28].copy_from_slice(&(data_size as u32).to_be_bytes());
        soun[28..32].copy_from_slice(&[0xff; 4]);
        soun[36..40].copy_from_slice(&1u32.to_be_bytes());
        soun[40..44].copy_from_slice(&(perm_off as u32).to_be_bytes());
        soun[44..48].copy_from_slice(&32u32.to_be_bytes());
        soun[perm_off + 6..perm_off + 10].copy_from_slice(b"tone");
        soun[data_off..data_off + 4].copy_from_slice(&1u32.to_be_bytes());
        soun[data_off + 4..data_off + 6].copy_from_slice(&16u16.to_be_bytes());
        soun[data_off + 6..data_off + 8].copy_from_slice(&1u16.to_be_bytes());
        soun[data_off + 8..data_off + 10].copy_from_slice(&1u16.to_be_bytes());
        soun[data_off + 12..data_off + 16].copy_from_slice(&0x5622_0000u32.to_be_bytes());
        soun[data_off + 16..data_off + 20].copy_from_slice(&1u32.to_be_bytes());
        soun[data_off + 32..data_off + 34].copy_from_slice(&0x2000u16.to_be_bytes());

        let sound_id = FourCC(*b"m&pg");
        write_synthetic_archive(&dir.join("tags/small install"), 0, &[]);
        write_synthetic_archive(
            &dir.join("plugins/Campaign Mod"),
            mandrake_tag::tag_files::TYPE_PLUGIN,
            &[(FourCC(*b"soun"), sound_id, soun)],
        );

        struct PostgameCue(FourCC);
        impl FrontEnd for PostgameCue {
            fn frame(&mut self, screen: &Screen<'_>, _input: &FrameInput<'_>) -> FrameOutput {
                let sounds = match screen {
                    Screen::Postgame(_) => vec![SoundCue::Music(self.0)],
                    _ => Vec::new(),
                };
                FrameOutput {
                    actions: Vec::new(),
                    sounds,
                }
            }
        }
        impl DrawInterface for PostgameCue {
            fn draw(&mut self, _frame: &mut InterfaceFrame<'_>) {}
        }
        impl WindowFrontEnd for PostgameCue {}

        let mesh = FourCC(*b"yewh");
        let catalog = Catalog {
            campaigns: vec![Campaign {
                plugins: vec!["Campaign Mod".to_owned()],
                entries: vec![ListEntry {
                    mesh,
                    name: Text::default(),
                    flags: ENTRY_SOLO | ENTRY_LISTED,
                    order: 1,
                    extra_flags: 0,
                    plugin_checksum: 1,
                }],
                checksum: 1,
                ..Campaign::default()
            }],
            levels: vec![Level {
                mesh,
                plugin_checksum: 1,
                ..Level::new(mesh)
            }],
            difficulties: vec![mandrake_session::Difficulty::default()],
            ..Catalog::default()
        };

        let audio = SharedAudio::new(44100, 1.0);
        let link = AudioLink {
            audio,
            stats: Arc::new(CallbackStats::default()),
        };
        let mut menu = Menu::with(
            Box::new(PostgameCue(sound_id)),
            catalog,
            Progress::default(),
        );
        menu.sound = MenuSound::new(Some(link.audio), dir.clone(), None, 1);

        menu.session.act(Action::NewGame {
            all_levels: true,
            include_secret: false,
        });
        menu.session.act(Action::StartLevel);
        menu.game_event(GameEvent::Loaded);
        menu.game_event(GameEvent::MapOver {
            report: PostgameReport {
                end_code: 1,
                ..PostgameReport::default()
            },
            veterans: Vec::new(),
        });
        assert!(matches!(menu.session.screen(), Screen::Postgame(_)));
        assert!(!menu.sound.busy());
        menu.step((800, 600), false, false, None);
        assert!(menu.sound.busy());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_plugins_hide_menu_campaigns_and_mapsets_without_affecting_film_tags() {
        let dir = std::env::temp_dir().join(format!(
            "m2-disabled-plugins-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(dir.join("tags")).unwrap();
        std::fs::create_dir_all(dir.join("plugins")).unwrap();

        let write_map_archive =
            |path: &Path, archive_type: i16, checksum: i32, mesh: FourCC, name: &str| {
                let mut mesh_header = vec![0xffu8; mandrake_tag::mesh_links::MESH_HEADER_SIZE];
                let flags: u32 = mandrake_session::rules::ENTRY_SOLO
                    | mandrake_session::rules::ENTRY_LISTED
                    | 0x0001;
                mesh_header[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
                mesh_header[0x54..0x58].copy_from_slice(&2i32.to_be_bytes());
                mesh_header[0x224..0x228].copy_from_slice(&0u32.to_be_bytes());

                let header = mandrake_tag::SBMonoHeader {
                    r#type: archive_type,
                    version: 1,
                    name: mandrake_tag::encode_c_string(name),
                    description: [0; 64],
                    entry_tag_count: 1,
                    tag_list_count: 1,
                    checksum: checksum.to_be_bytes(),
                    flags: 1,
                    size: 0,
                    header_checksum: [0; 4],
                    padding: [0; 4],
                    signature: mandrake_tag::SBMonoHeader::SIG_DNG2,
                };
                let entry = mandrake_tag::SBEntryTag {
                    tag_id: mesh,
                    reserved1: [0; 12],
                    internal_name: mandrake_tag::encode_c_string("01 level"),
                    display_name: mandrake_tag::encode_c_string(name),
                    description: [0; 32],
                };
                let tag = mandrake_tag::MonolithTag {
                    header: mandrake_tag::SBTagHeader {
                        identifier: 0,
                        flags: 0,
                        tag_type_idx: archive_type as i8,
                        name: mandrake_tag::encode_c_string("mesh"),
                        tag_type: FourCC(*b"mesh"),
                        tag_id: mesh,
                        tag_data_offset: 0,
                        tag_data_size: 0,
                        user_data: 0,
                        version: 1,
                        destination: 0,
                        owner_index: 0,
                        signature: mandrake_tag::SBTagHeader::SIGNATURE,
                    },
                    data: mesh_header,
                };
                let bytes = mandrake_tag::write_monolith(&header, &[entry], &[tag]).unwrap();
                std::fs::write(path, bytes).unwrap();
            };

        write_map_archive(
            &dir.join("tags/small install"),
            3,
            1,
            FourCC(*b"b001"),
            "Base Level",
        );
        write_map_archive(
            &dir.join("plugins/Hidden Campaign"),
            mandrake_tag::tag_files::TYPE_PLUGIN,
            10,
            FourCC(*b"h001"),
            "Hidden Campaign",
        );
        write_map_archive(
            &dir.join("plugins/Visible Campaign"),
            mandrake_tag::tag_files::TYPE_PLUGIN,
            20,
            FourCC(*b"v001"),
            "Visible Campaign",
        );

        let (all_tags, catalog) =
            build_menu_tags_and_catalog(&dir, None, &["hidden campaign".to_owned()]);

        let campaign_names: Vec<String> = catalog
            .campaigns
            .iter()
            .map(|c| c.name.to_plain_utf8())
            .collect();
        assert!(campaign_names.iter().any(|n| n == "Visible Campaign"));
        assert!(!campaign_names.iter().any(|n| n == "Hidden Campaign"));

        let net_names: Vec<String> = catalog
            .net_mapsets
            .iter()
            .map(|c| c.name.to_plain_utf8())
            .collect();
        assert!(net_names.iter().any(|n| n == "Visible Campaign"));
        assert!(!net_names.iter().any(|n| n == "Hidden Campaign"));

        let all_tag_plugin_names: Vec<&str> =
            all_tags.plugins.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            all_tag_plugin_names,
            vec!["Hidden Campaign", "Visible Campaign"]
        );
        assert!(dir.join("plugins/Hidden Campaign").is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn awaiting_first_briefing_frame_clears_only_after_first_briefing_draw() {
        use mandrake_session::catalog::{Campaign, Level, ListEntry};
        use mandrake_session::rules::{ENTRY_LISTED, ENTRY_SOLO};
        use mandrake_session::text::Text;

        let mesh = FourCC(*b"01wc");
        let catalog = Catalog {
            campaigns: vec![Campaign {
                entries: vec![ListEntry {
                    mesh,
                    name: Text::default(),
                    flags: ENTRY_SOLO | ENTRY_LISTED,
                    order: 1,
                    extra_flags: 0,
                    plugin_checksum: -1,
                }],
                checksum: -1,
                ..Campaign::default()
            }],
            levels: vec![Level {
                mesh,
                pre_art: Some(FourCC(*b"01pr")),
                briefing_text: Some(Text(b"Willow Creek".to_vec())),
                ..Level::new(mesh)
            }],
            difficulties: vec![mandrake_session::Difficulty::default()],
            ..Catalog::default()
        };

        let seen = Rc::new(RefCell::new(Seen::default()));
        let mut menu = Menu::with(Box::new(Fake(seen.clone())), catalog, Progress::default());
        menu.session.act(Action::NewGame {
            all_levels: true,
            include_secret: false,
        });
        assert!(!menu.awaiting_first_briefing_frame());

        seen.borrow_mut().answers.push(Action::StartLevel);
        let _ = menu.step((800, 600), false, false, None);
        assert!(matches!(menu.session.screen(), Screen::Briefing(_)));
        assert!(menu.awaiting_first_briefing_frame());

        menu.mark_frame_drawn();
        assert!(
            menu.awaiting_first_briefing_frame(),
            "drawing the NewGame click frame does not count as drawing Briefing"
        );

        let _ = menu.step((800, 600), false, false, None);
        assert!(menu.awaiting_first_briefing_frame());

        menu.mark_frame_drawn();
        assert!(!menu.awaiting_first_briefing_frame());

        menu.session.act(Action::BriefingDone);
        let _ = menu.step((800, 600), false, false, None);
        assert!(!menu.awaiting_first_briefing_frame());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn hot_mount_refresh_plugins_updates_catalog_films_and_networking() {
        let dir = std::env::temp_dir().join(format!(
            "m2-hot-mount-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tags")).unwrap();
        std::fs::create_dir_all(dir.join("plugins")).unwrap();
        std::fs::create_dir_all(dir.join("recordings")).unwrap();

        let write_map_archive =
            |path: &Path, archive_type: i16, checksum: i32, mesh: FourCC, name: &str| {
                let mut mesh_header = vec![0xffu8; mandrake_tag::mesh_links::MESH_HEADER_SIZE];
                let flags: u32 = mandrake_session::rules::ENTRY_SOLO
                    | mandrake_session::rules::ENTRY_LISTED
                    | 0x0001;
                mesh_header[0x4c..0x50].copy_from_slice(&flags.to_be_bytes());
                mesh_header[0x54..0x58].copy_from_slice(&2i32.to_be_bytes());
                mesh_header[0x224..0x228].copy_from_slice(&0u32.to_be_bytes());

                let header = mandrake_tag::SBMonoHeader {
                    r#type: archive_type,
                    version: 1,
                    name: mandrake_tag::encode_c_string(name),
                    description: [0; 64],
                    entry_tag_count: 1,
                    tag_list_count: 1,
                    checksum: checksum.to_be_bytes(),
                    flags: 1,
                    size: 0,
                    header_checksum: [0; 4],
                    padding: [0; 4],
                    signature: mandrake_tag::SBMonoHeader::SIG_DNG2,
                };
                let entry = mandrake_tag::SBEntryTag {
                    tag_id: mesh,
                    reserved1: [0; 12],
                    internal_name: mandrake_tag::encode_c_string("01 level"),
                    display_name: mandrake_tag::encode_c_string(name),
                    description: [0; 32],
                };
                let tag = mandrake_tag::MonolithTag {
                    header: mandrake_tag::SBTagHeader {
                        identifier: 0,
                        flags: 0,
                        tag_type_idx: archive_type as i8,
                        name: mandrake_tag::encode_c_string("mesh"),
                        tag_type: FourCC(*b"mesh"),
                        tag_id: mesh,
                        tag_data_offset: 0,
                        tag_data_size: 0,
                        user_data: 0,
                        version: 1,
                        destination: 0,
                        owner_index: 0,
                        signature: mandrake_tag::SBTagHeader::SIGNATURE,
                    },
                    data: mesh_header,
                };
                let bytes = mandrake_tag::write_monolith(&header, &[entry], &[tag]).unwrap();
                std::fs::write(path, bytes).unwrap();
            };

        let base_mesh = FourCC(*b"b001");
        let plugin_mesh = FourCC(*b"h002");
        let plugin_checksum = 0x3344_5566u32;
        write_map_archive(
            &dir.join("tags/small install"),
            3,
            1,
            base_mesh,
            "Base Level",
        );

        let new_game =
            mandrake_rec::writer::NewGameData::solo(&mandrake_rec::writer::SoloNewGame {
                mesh: plugin_mesh,
                difficulty: 2,
                seed: 42,
                options: 0,
                plugins: vec![mandrake_rec::header::PluginInfo {
                    name: "Hot Mounted Campaign".to_owned(),
                    url: String::new(),
                    checksum: plugin_checksum,
                }],
            });
        let rec_header = mandrake_rec::writer::recording_header(
            3,
            &new_game,
            120,
            mandrake_rec::writer::BlockSizes::default(),
            false,
        );
        let film_bytes = mandrake_rec::writer::film_file(b"DesertReplay", plugin_mesh, &rec_header);
        std::fs::write(dir.join("recordings/DesertReplay.m2rec"), film_bytes).unwrap();

        let (tags, catalog) = build_menu_tags_and_catalog(&dir, None, &[]);
        assert!(
            !catalog
                .campaigns
                .iter()
                .any(|c| c.name.to_plain_utf8() == "Hot Mounted Campaign")
        );

        let seen = Rc::new(RefCell::new(Seen::default()));
        let mut menu = Menu::with(Box::new(Fake(seen)), catalog, Progress::default());
        menu.game_dir = dir.clone();
        menu.tags = Some(tags);
        menu.list_films();
        menu.session.act(Action::OpenFilms);
        menu.list_films();
        let Screen::Films(films_before) = menu.session.screen() else {
            panic!("expected Films screen");
        };
        assert!(films_before.can_view);
        assert!(films_before.find_plugins);
        assert!(films_before.details.as_ref().unwrap().game.plugins_missing);

        write_map_archive(
            &dir.join("plugins/Hot Mounted Campaign"),
            mandrake_tag::tag_files::TYPE_PLUGIN,
            plugin_checksum as i32,
            plugin_mesh,
            "Hot Mounted Campaign",
        );

        let mut args = crate::conf::parse_args(vec![
            std::ffi::OsString::from("mandrake"),
            std::ffi::OsString::from("--headless"),
        ])
        .unwrap();
        args.archive = dir.join("tags/small install");
        let count = menu.refresh_plugins(&args).len();
        assert_eq!(count, 1);

        let Screen::Films(films_after) = menu.session.screen() else {
            panic!("expected Films screen after refresh");
        };
        assert!(films_after.can_view);
        assert!(!films_after.find_plugins);
        assert!(!films_after.details.as_ref().unwrap().game.plugins_missing);
        assert!(films_after.details.as_ref().unwrap().game.plugins_present);

        menu.session.act(Action::Cancel);
        menu.session.act(Action::NewGame {
            all_levels: true,
            include_secret: false,
        });
        let Screen::NewGame(ng) = menu.session.screen() else {
            panic!("expected NewGame screen");
        };
        assert!(
            ng.campaigns
                .iter()
                .any(|c| c.to_plain_utf8() == "Hot Mounted Campaign")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn step_with_quit_hook_reports_metaserver_score_before_quit_clears_active_game() {
        use mandrake_net::metaserver::client::MetaserverEvent;
        use mandrake_net::metaserver::wire::{
            GameAuxData, GameListEntry, GameScorePacket, MetaserverGameBlob, MetaserverPlayerData,
            PlayerAuxData, RoomInfo, verb,
        };
        use mandrake_session::metaserver::{
            MetaserverAction, MetaserverConfig, MetaserverPlugin, MetaserverRequest,
        };
        use mandrake_session::net::{
            CODE_START, NetEvent, NetSettings, Networking, host_description,
        };

        let setup_active_metaserver_match = || {
            let (mut menu, seen) = menu();
            let mut settings = NetSettings::default();
            settings.set_name(&mandrake_session::Text(b"Alric".to_vec()));
            settings.set_team(&mandrake_session::Text(b"Legion".to_vec()));
            let _ = menu.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
                settings,
                plugins: Vec::new(),
                foundation_checksum: 0x1234,
                allow_downloads: false,
                server: None,
            }))));
            menu.session.set_metaserver_config(MetaserverConfig {
                installed_plugins: vec![MetaserverPlugin::from_host_spec(
                    "Bagrada",
                    "127.0.0.1:6321",
                )],
                active_plugin: Some("Bagrada".to_owned()),
                default_host: "127.0.0.1".to_owned(),
                default_port: 6321,
                ..MetaserverConfig::default()
            });
            let _ = menu.drain_metaserver_requests();

            menu.act(Action::Multiplayer);
            menu.session.metaserver_action(MetaserverAction::Connect {
                login: mandrake_session::Text(b"alric".to_vec()),
                password: mandrake_session::Text(b"pw".to_vec()),
                guest: false,
                save_password: false,
                update_appearance: false,
            });
            let _ = menu.drain_metaserver_requests();
            menu.session
                .metaserver_wire_event(MetaserverEvent::LoggedIn {
                    user_id: 101,
                    order_id: 0,
                });
            let pd = MetaserverPlayerData {
                name: b"Alric".to_vec(),
                team_name: b"Legion".to_vec(),
                ..MetaserverPlayerData::default()
            };
            menu.session
                .metaserver_wire_event(MetaserverEvent::CanonicalPlayerData {
                    aux: PlayerAuxData {
                        player_id: 101,
                        ..PlayerAuxData::default()
                    },
                    data: pd.to_bytes(),
                });
            menu.session
                .metaserver_wire_event(MetaserverEvent::RoomList(vec![RoomInfo {
                    room_id: 1,
                    port: 6322,
                    ..RoomInfo::default()
                }]));
            let _ = menu.drain_metaserver_requests();
            menu.session
                .metaserver_wire_event(MetaserverEvent::RoomEntered {
                    room_id: 1,
                    user_id: 101,
                    max_players_per_room: 50,
                });
            let _ = menu.drain_metaserver_requests();

            menu.session.metaserver_action(MetaserverAction::HostGame {
                name: mandrake_session::Text(b"Midgame Quit".to_vec()),
                password: mandrake_session::Text::default(),
                port: 3453,
                autohost: false,
            });
            let _ = menu.session.take_requests();
            let _ = menu.drain_metaserver_requests();
            let _ = menu.game_event(GameEvent::Net(NetEvent::Listening));
            let _ = menu.drain_metaserver_requests();

            let mut desc = host_description(
                &mandrake_session::Text(b"Midgame Quit".to_vec()),
                &mandrake_session::Text::default(),
                0x1234,
            );
            desc.parameters.field_28 = 1;
            let blob = MetaserverGameBlob::from_game_description(&desc, 1);
            let raw_data = blob.to_bytes();
            menu.session
                .metaserver_wire_event(MetaserverEvent::GameList(vec![GameListEntry {
                    aux: GameAuxData {
                        game_id: 777,
                        port: 3453,
                        verb: verb::ADD as u8,
                        creating_player_id: 101,
                        game_data_length: raw_data.len() as u16,
                        ..GameAuxData::default()
                    },
                    raw_data,
                }]));
            let _ = menu.game_event(GameEvent::Net(NetEvent::Configuration(CODE_START)));
            let _ = menu.drain_metaserver_requests();
            let _ = menu.game_event(GameEvent::Loaded);
            let _ = menu.game_event(GameEvent::Net(NetEvent::AllSynced));
            assert!(menu.active_game_is_metaserver());
            (menu, seen)
        };

        let (mut menu, seen) = setup_active_metaserver_match();
        menu.act(Action::OpenPause);
        seen.borrow_mut().answers.push(Action::QuitToMenu);
        let reqs = menu.step_with_quit_hook((800, 600), false, false, Some(90), |m| {
            let _ = crate::metaserver::report_metaserver_score_once(
                &mut m.session,
                &mut m.score_reported_for_match,
                true,
                || GameScorePacket {
                    game_id: 777,
                    ..GameScorePacket::default()
                },
            );
        });
        assert!(reqs.contains(&Request::DropGame));
        assert!(!menu.active_game_is_metaserver());
        let mreqs = menu.drain_metaserver_requests();
        let score_pos = mreqs
            .iter()
            .position(|r| matches!(r, MetaserverRequest::SendGameScore(s) if s.game_id == 777))
            .expect("SendGameScore queued");
        let remove_pos = mreqs
            .iter()
            .position(|r| matches!(r, MetaserverRequest::SyncGameRemove))
            .expect("SyncGameRemove queued");
        assert!(score_pos < remove_pos);

        let (mut scripted_menu, _seen2) = setup_active_metaserver_match();
        scripted_menu.script = [ScriptStep::PauseQuit(10)].into_iter().collect();
        let reqs = scripted_menu.step_with_quit_hook((800, 600), false, false, Some(10), |m| {
            let _ = crate::metaserver::report_metaserver_score_once(
                &mut m.session,
                &mut m.score_reported_for_match,
                true,
                || GameScorePacket {
                    game_id: 777,
                    ..GameScorePacket::default()
                },
            );
        });
        assert!(reqs.contains(&Request::DropGame));
        let mreqs = scripted_menu.drain_metaserver_requests();
        let score_pos = mreqs
            .iter()
            .position(|r| matches!(r, MetaserverRequest::SendGameScore(s) if s.game_id == 777))
            .expect("scripted SendGameScore queued");
        let remove_pos = mreqs
            .iter()
            .position(|r| matches!(r, MetaserverRequest::SyncGameRemove))
            .expect("scripted SyncGameRemove queued");
        assert!(score_pos < remove_pos);
    }

    #[test]
    fn myth2_menu_seeds_and_updates_metaserver_game_name_from_net_settings() {
        use mandrake_session::net::NetSettings;

        let (mut m, seen) = menu();
        let unset = NetSettings::default();
        m.set_metaserver_host_port(unset.port);
        m.set_metaserver_game_name(crate::metaserver::default_metaserver_game_name(&unset));
        assert_eq!(
            seen.borrow().metaserver_host_port,
            Some(mandrake_session::net::DEFAULT_PORT)
        );
        assert_eq!(
            seen.borrow().metaserver_game_name,
            Some(mandrake_session::Text::default())
        );

        let mut player = NetSettings {
            port: 3461,
            ..NetSettings::default()
        };
        player.set_name(&mandrake_session::Text(b"Connacht".to_vec()));
        m.set_metaserver_host_port(player.port);
        m.set_metaserver_game_name(crate::metaserver::default_metaserver_game_name(&player));
        assert_eq!(seen.borrow().metaserver_host_port, Some(3461));
        assert_eq!(
            seen.borrow().metaserver_game_name,
            Some(mandrake_session::Text(b"Connacht's Game".to_vec()))
        );

        let mut long_player = NetSettings::default();
        long_player.set_name(&mandrake_session::Text(
            b"CommanderOfTheWesternLegion1234".to_vec(),
        ));
        let truncated = crate::metaserver::default_metaserver_game_name(&long_player);
        assert_eq!(truncated.0.len(), 31);
    }

    #[test]
    fn myth2_menu_metaserver_startup_arms_target_and_auto_connects_transiently() {
        use clap::Parser;
        use mandrake_session::metaserver::{
            MetaserverConfig, MetaserverRequest, MetaserverScreen, MetaserverSettings,
            MetaserverStartupAction, MetaserverStartupTarget,
        };
        use mandrake_session::net::{NetEvent, NetSettings, Networking};

        let args = Args::try_parse_from([
            "mandrake",
            "--metaserver-room",
            "2",
            "--metaserver-join-host",
            "42",
            "--metaserver-guest",
        ])
        .unwrap();

        let (mut m, _seen) = menu();
        let mut saved_ms = MetaserverSettings {
            login: mandrake_session::Text(b"Alric".to_vec()),
            save_password: true,
            last_room: Some(1),
            ..MetaserverSettings::default()
        };
        saved_ms.set_password_plaintext(b"keep-me");
        let original_ms = saved_ms.clone();
        m.session.set_metaserver_config(MetaserverConfig {
            settings: saved_ms,
            default_host: "meta.bagrada.net".to_owned(),
            ..MetaserverConfig::default()
        });
        let _ = m.game_event(GameEvent::Net(NetEvent::Available(Box::new(Networking {
            settings: NetSettings::default(),
            plugins: Vec::new(),
            foundation_checksum: 0xabcd,
            allow_downloads: false,
            server: None,
        }))));

        let target = crate::metaserver::build_metaserver_startup_target(
            &args,
            mandrake_session::Text(b"Alric's Game".to_vec()),
            3453,
        );
        m.set_metaserver_startup_target(target);
        let active_ms = m.metaserver_settings().cloned().unwrap_or_default();
        let active_host = m.metaserver_active_host();
        let connect_action = crate::metaserver::resolve_startup_connect_action(
            &args,
            &active_ms,
            &active_host,
            None,
        );
        let _ = m.act(Action::Multiplayer);
        if let Some(action) = connect_action {
            let _ = m.metaserver_action(action);
        }

        assert_eq!(
            m.session.metaserver_startup_target(),
            Some(&MetaserverStartupTarget {
                room_id: Some(2),
                action: MetaserverStartupAction::JoinGame {
                    host_user_id: Some(42),
                    game_name: None,
                },
            })
        );
        assert!(matches!(
            m.session.metaserver_screen(),
            Some(MetaserverScreen::Connecting(_))
        ));
        let reqs = m.drain_metaserver_requests();
        assert!(
            !reqs
                .iter()
                .any(|r| matches!(r, MetaserverRequest::SaveSettings(_)))
        );
        assert_eq!(m.metaserver_settings(), Some(&original_ms));
    }
}
