use crate::{tfl_frame_parts, tfl_live, tfl_menu};

use crate::app::cursor::{CursorBitmap, SoftwareCursor};
use crate::app::cutscene::{Cutscene, HdLookup};
#[cfg(not(target_arch = "wasm32"))]
use crate::app::game_scene::SceneFrame;
use crate::app::game_scene::SceneSetup;
use crate::app::menu_sound::{MenuSound, NO_MENU_MUSIC};
use crate::app::shell_game::{LoadFlow, LoadWork};
use crate::app::view_settings::ViewSettings;
use crate::args::Args;
use crate::audio_out::AudioLink;
use crate::controls::{Controls, HeldKeys};
use crate::tfl_game::TflReplay;
use crate::tfl_map::TflMap;
use crate::tfl_map::load_tfl_map;
use crate::ui_scale::{UiFilter, UiScale};
use mandrake_common::FourCC;
#[cfg(not(target_arch = "wasm32"))]
use mandrake_dialogs::canvas::CanvasFit;
use mandrake_render::InterfaceFrame;
use mandrake_session::UiEvent;
use mandrake_view::interface_bitmap::InterfaceArt;
use mandrake_view::interface_picture::InterfaceFilter;

use crate::clock::Instant;
#[cfg(not(target_arch = "wasm32"))]
use tfl_menu::dialogs::CANVAS;
use tfl_menu::dialogs::{MenuInput, TflDialogs, TflQuitDialog};
use tfl_menu::{ProgressFile, TflLaunch, TflMovie};
use tracing::info;
#[cfg(not(target_arch = "wasm32"))]
use winit::event::{ElementState, WindowEvent};
use winit::keyboard::ModifiersState;

use super::game_scene::*;
use super::input::*;

pub(crate) fn opens_menus(args: &Args) -> bool {
    let mut a = args.clone();
    a.frame_budget = None;
    crate::args::wants_menu(&a) || a.play.is_some()
}

pub(super) const NETWORK_GAME_MODE: i16 = 1;

pub(crate) fn run_tfl(args: &Args, game_dir: &std::path::Path) -> anyhow::Result<()> {
    if args.capture_spec().is_none() && args.screenshot.is_none() && opens_menus(args) {
        return run_window(args, None, None, None);
    }
    let map = load_tfl_map(game_dir, args.replay.as_deref(), args.mesh.as_deref())?;
    if let Some(spec) = args.capture_spec() {
        return super::headless::capture_tfl_video(&map, game_dir, args, &spec);
    }
    let Some(out) = args.screenshot.as_deref() else {
        let replay = TflReplay::new(game_dir, &map);
        return run_tfl_window(args, map, replay);
    };
    super::headless::run_tfl_headless(args, game_dir, &map, out)
}

pub(crate) fn run_tfl_window(
    args: &Args,
    map: TflMap,
    replay: Option<TflReplay>,
) -> anyhow::Result<()> {
    run_window(args, Some(map), replay, None)
}

pub(crate) fn run_tfl_net_window(
    args: &Args,
    game_dir: &std::path::Path,
    net: crate::tfl_net::TflNetWindow,
) -> anyhow::Result<()> {
    let mut net = net;
    let (map, replay) = net.load(game_dir)?;
    run_window(args, Some(map), replay, Some(Box::new(net)))
}

pub(super) fn run_window(
    args: &Args,
    map: Option<TflMap>,
    replay: Option<TflReplay>,
    net: Option<Box<crate::tfl_net::TflNetWindow>>,
) -> anyhow::Result<()> {
    let (controls, _) = crate::controls::tfl::load(args.conf.as_deref());
    let host = crate::app::shell::ShellHost::new(args.clone());
    let interp = host.view().sprite_interpolation;
    crate::sprite_interp::install(interp);
    println!(
        "TFL: sprite in-betweens {} (F9 toggles; cache {})",
        if interp { "on" } else { "off" },
        crate::sprite_interp::cache_dir("tfl").map_or("none".into(), |d| d.display().to_string())
    );
    host.run_scene(controls.clone(), |args, setup| {
        let mut app = TflApp::new(args, setup, map, replay, controls)?;
        if let Some(net) = net {
            app.start_network_game(net);
        }
        Ok(Box::new(app))
    })
}

pub(super) fn tfl_cursor_from_archive(archive: &mandrake_tag::TagArchive) -> Option<CursorBitmap> {
    const CURSOR_SEQUENCE: i32 = 3;
    let collection = interface_collection(archive);
    let art = InterfaceArt::from_bytes(crate::tfl_map::tag_data(archive, b".256", collection)?)?;
    CursorBitmap::of_art(&art, CURSOR_SEQUENCE)
}

pub(super) fn interface_collection(archive: &mandrake_tag::TagArchive) -> FourCC {
    let stin = FourCC::new(*b"stin");
    crate::tfl_map::tag_data(archive, b"inte", stin)
        .and_then(|d| mandrake_tag::interface::InterfaceDefinition::from_bytes(&d).ok())
        .and_then(|d| d.collection)
        .unwrap_or(stin)
}

pub(super) struct Menus {
    pub(super) session: mandrake_session::Session,
    pub(super) progress: Option<ProgressFile>,
    pub(super) dialogs: TflDialogs,
    pub(super) sound: MenuSound,
    pub(super) events: Vec<UiEvent>,
    pub(super) clock: Instant,
    pub(super) modifiers: ModifiersState,
    pub(super) g_held: bool,
    pub(super) gpu: Option<MenuGpu>,
    pub(super) audio: Option<AudioLink>,
    pub(super) cutscene_hd: bool,
    pub(super) movie: Option<MoviePlaying>,
    pub(super) on_black: bool,
    pub(super) pending: Option<TflLaunch>,
    pub(super) net: crate::tfl_net::menu::TflMenuNet,
}

pub(super) struct MoviePlaying {
    pub(super) movie: TflMovie,
    pub(super) film: Option<Cutscene>,
}

pub(super) type MenuGpu = mandrake_render::MenuCanvasGpu;

impl Menus {
    pub(super) fn new(
        game_dir: &std::path::Path,
        args: &Args,
        audio: Option<AudioLink>,
        tfl_tags: Option<std::sync::Arc<mandrake_tag::TagArchive>>,
    ) -> anyhow::Result<Self> {
        let archive = match tfl_tags {
            Some(tags) => tags,
            None => std::sync::Arc::new(
                mandrake_tag::tag_files::open_tfl_tags(game_dir)
                    .map_err(|e| anyhow::anyhow!("TFL tags in {}: {e}", game_dir.display()))?,
            ),
        };
        let (mut session, progress) = tfl_menu::open_session_with_archive(
            game_dir,
            std::sync::Arc::clone(&archive),
            tfl_live::our_films_dir(),
            crate::user_dirs::config_file(tfl_menu::TFL_PROGRESS_FILE),
        );
        println!(
            "TFL menus: the main menu (the splash and the intro aren't shown: TFL 1.5 goes \
             straight to the main menu on this install)"
        );
        let audio = audio.filter(|_| !args.mute);
        let audio_for_movies = audio.clone();
        let interface = crate::interface_config::load(args.conf.as_deref(), false)
            .with_cutscene_hd(args.cutscene_hd.map(|hd| hd == crate::args::CutsceneHd::On));
        let cutscene_hd = interface.cutscene_hd;
        let flags = crate::app::sound::sound_preference_flags(&args.archive);
        session.tfl_set_menu_music(flags & NO_MENU_MUSIC == 0);
        if let Some((level, code)) = std::env::var("M2_TFL_EPILOGUE")
            .ok()
            .and_then(|v| v.split_once(':').map(|(l, c)| (l.to_owned(), c.to_owned())))
            && let (Ok(level), Ok(code)) = (<[u8; 4]>::try_from(level.as_bytes()), code.parse())
        {
            println!(
                "TFL menus: M2_TFL_EPILOGUE: {} ended with code {code}",
                FourCC(level)
            );
            let difficulty = session.tfl().map_or(2, |t| t.prefs.difficulty);
            session.tfl_level_over(FourCC(level), difficulty, code, None);
        }
        if let Some(level) = &args.play {
            session
                .tfl_walk_to_level(level, args.difficulty)
                .map_err(anyhow::Error::msg)?;
        }
        tfl_menu::list_saves(&mut session, tfl_live::save::saves_dir().as_deref());
        let pending = tfl_menu::take_launch(&mut session, progress.as_ref());
        let dialogs = TflDialogs::with_shared_archive(std::sync::Arc::clone(&archive));
        let wire_mode = if args.tfl_15_wire {
            mandrake_net::tfl::TflWireMode::Stock15
        } else {
            mandrake_net::tfl::TflWireMode::Mandrake
        };
        let net = crate::tfl_net::menu::TflMenuNet::new_with_options(
            std::sync::Arc::clone(&archive),
            true,
            crate::settings::user_settings_path(),
            Some(game_dir.to_path_buf()),
            wire_mode,
        );
        Ok(Self {
            session,
            progress,
            dialogs,
            sound: MenuSound::tfl(
                audio.map(|l| l.audio),
                archive,
                crate::clock::SystemTime::now()
                    .duration_since(crate::clock::UNIX_EPOCH)
                    .map_or(0, |d| d.subsec_nanos()),
            ),
            events: Vec::new(),
            clock: Instant::now(),
            modifiers: ModifiersState::empty(),
            g_held: false,
            gpu: None,
            audio: audio_for_movies,
            cutscene_hd,
            movie: None,
            on_black: false,
            pending,
            net,
        })
    }

    pub(super) fn pump(
        &mut self,
        game: Option<&mut crate::tfl_net::TflNetWindow>,
    ) -> Option<TflLaunch> {
        crate::tfl_net::menu::pump(
            &mut self.session,
            self.progress.as_ref(),
            &mut self.net,
            game,
        )
    }

    pub(super) fn clear_held_input(&mut self) {
        self.modifiers = ModifiersState::empty();
        self.g_held = false;
    }

    pub(super) fn movie_frame(&mut self, movie: TflMovie) -> Option<TflLaunch> {
        self.events.clear();
        let playing = match &mut self.movie {
            Some(p) if p.movie == movie => p,
            _ => {
                self.sound.stop();
                let film = self
                    .session
                    .tfl()
                    .and_then(|t| t.movie_data(movie.id))
                    .and_then(|data| {
                        Cutscene::from_data(
                            &format!("moov {}", movie.id),
                            data,
                            self.audio.clone(),
                            HdLookup::tfl_movie(movie.id, self.cutscene_hd),
                        )
                    });
                println!(
                    "TFL menus: movie {}{}{}",
                    movie.id,
                    if movie.skippable {
                        ""
                    } else {
                        " (can't be skipped)"
                    },
                    if film.is_none() { ": won't play" } else { "" }
                );
                self.movie.insert(MoviePlaying { movie, film })
            }
        };
        if let Some(film) = &mut playing.film {
            film.update(crate::clock::Instant::now());
            if !film.is_over() {
                return None;
            }
        }
        self.movie = None;
        println!("TFL menus: movie {} over", movie.id);
        self.session
            .game_event(mandrake_session::GameEvent::CutsceneOver);
        let launch = tfl_menu::take_launch(&mut self.session, self.progress.as_ref());
        self.on_black = launch.is_some();
        launch
    }

    pub(super) fn now_ms(&self) -> u64 {
        self.clock.elapsed().as_millis() as u64
    }

    pub(super) fn fade_sound(&mut self) {
        let now_ms = self.now_ms();
        self.sound.cue(
            mandrake_session::SoundCue::FadeOut {
                ticks: mandrake_dialogs::screens::campaign_end::SOUND_FADE_TICKS,
            },
            now_ms,
        );
    }

    pub(super) fn frame(&mut self) -> Option<TflLaunch> {
        if let Some(launch) = self.pending.take() {
            return Some(launch);
        }
        if let mandrake_session::Screen::Cutscene(mandrake_session::Cutscene {
            movie: Some(movie),
            ..
        }) = self.session.screen()
        {
            return self.movie_frame(*movie);
        }
        self.net.step(&mut self.session);
        if let Some(launch) = self.pump(None) {
            return Some(launch);
        }
        let now_ms = self.now_ms();
        self.sound.update(now_ms);
        let input = MenuInput {
            events: &self.events,
            now_ms,
            shift: self.modifiers.shift_key(),
            ctrl: self.modifiers.control_key(),
            g_held: self.g_held,
            music_busy: self.sound.busy(),
        };
        let out = self.dialogs.frame(&self.session, &input);
        self.events.clear();
        for cue in out.sounds {
            self.sound.cue(cue, now_ms);
        }
        for action in out.actions {
            self.session.act(action);
            if let Some(launch) = self.pump(None) {
                return Some(launch);
            }
        }
        None
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn sprite_cache_overlay_needed(
    archive: &mandrake_tag::TagArchive,
    cache_dir: &std::path::Path,
    installed: bool,
    sprite_interpolation: bool,
) -> bool {
    installed
        && sprite_interpolation
        && crate::sprite_interp_gen::TflSpriteCacheGen::missing_count(archive, cache_dir) > 0
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) enum SpriteCachePhase {
    Prompt {
        archive: std::sync::Arc<mandrake_tag::TagArchive>,
        cache_dir: std::path::PathBuf,
        prompt: Option<mandrake_dialogs::tfl::TflSpriteCachePrompt>,
    },
    Generating {
        generator: Box<crate::sprite_interp_gen::TflSpriteCacheGen>,
        screen: Option<mandrake_dialogs::tfl::TflProgressScreen>,
        next_step_at: Instant,
    },
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) struct SpriteCacheOverlay {
    pub(super) phase: SpriteCachePhase,
    pub(super) gpu: Option<MenuGpu>,
    pub(super) pending_game: Option<(TflMap, Option<TflReplay>)>,
    pub(super) events: Vec<UiEvent>,
    pub(super) modifiers: ModifiersState,
    pub(super) is_integrated_or_cpu: bool,
}

pub(super) struct QuitDialogCache {
    dialog: Option<TflQuitDialog>,
    tags: Option<std::sync::Arc<mandrake_tag::TagArchive>>,
}

impl QuitDialogCache {
    fn new(tags: Option<std::sync::Arc<mandrake_tag::TagArchive>>) -> Self {
        Self { dialog: None, tags }
    }
}

pub(crate) struct TflApp {
    pub(super) args: Args,
    pub(super) view: ViewSettings,
    pub(super) audio: Option<AudioLink>,
    pub(super) depth: Option<((u32, u32), wgpu::TextureView)>,
    pub(super) scene_scale: Option<mandrake_render::SceneScaleTarget>,
    pub(super) size: (u32, u32),
    pub(super) exit: bool,
    pub(super) load: LoadFlow<TflLaunch>,
    pub(super) fade: Option<mandrake_render::ScreenFade>,
    pub(super) cursor: Option<SoftwareCursor>,
    pub(super) system_arrow: bool,
    pub(super) mouse: Option<(i32, i32)>,
    pub(super) ui: Option<UiScale>,
    pub(super) game: Option<GameView>,
    pub(super) report_backdrop: Option<GameView>,
    pub(super) menus: Option<Menus>,
    pub(super) controls: Controls,
    pub(super) keys: HeldKeys,
    pub(super) caps_lock_key: crate::interface_state::CapsLockKey,
    pub(super) menu_filter: InterfaceFilter,
    pub(super) cutscene_filter: InterfaceFilter,
    pub(super) ui_filter: Option<UiFilter>,
    pub(super) wheel: crate::controls::WheelState,
    pub(super) wheel_notches: crate::app::input::WheelNotches,
    pub(super) last_tick: Instant,
    pub(super) started: Instant,
    pub(super) parts: Option<tfl_frame_parts::FrameParts>,
    pub(super) tfl_tags: Option<std::sync::Arc<mandrake_tag::TagArchive>>,
    pub(super) quit_cache: QuitDialogCache,
    pub(super) held_actions: Vec<u16>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) sprite_gen: Option<SpriteCacheOverlay>,
}

impl TflApp {
    pub(super) fn open_quit_dialog(
        cache: &mut QuitDialogCache,
        dir: Option<std::path::PathBuf>,
    ) -> Option<TflQuitDialog> {
        if let Some(quit) = cache.dialog.take() {
            return Some(quit);
        }
        if let Some(tags) = cache.tags.as_ref() {
            return TflQuitDialog::open_shared(std::sync::Arc::clone(tags));
        }
        let tags = dir
            .and_then(|d| mandrake_tag::tag_files::open_tfl_tags(&d).ok())
            .map(std::sync::Arc::new)?;
        let quit = TflQuitDialog::open_shared(std::sync::Arc::clone(&tags));
        cache.tags = Some(tags);
        quit
    }

    pub(super) fn close_quit_dialog(cache: &mut QuitDialogCache, quit: &mut Option<TflQuitDialog>) {
        if let Some(mut dialog) = quit.take() {
            dialog.frame_screen(&mandrake_session::Screen::Playing { overlay: None }, &[], 0);
            cache.dialog = Some(dialog);
        }
    }

    pub(super) fn caps_lock(&self) -> Option<mandrake_view::selection::state::CapsLock> {
        self.caps_lock_key
            .is_down()
            .then(|| crate::interface_state::caps_lock_mode(self.controls.options.caps_lock))
    }

    pub(super) fn new(
        args: &Args,
        setup: SceneSetup,
        map: impl Into<Option<TflMap>>,
        replay: Option<TflReplay>,
        controls: Controls,
    ) -> anyhow::Result<Self> {
        let map: Option<TflMap> = map.into();
        let game_dir = crate::tfl_game::chosen_game(args).1;
        let tfl_tags = game_dir
            .as_deref()
            .and_then(|dir| mandrake_tag::tag_files::open_tfl_tags(dir).ok())
            .map(std::sync::Arc::new);
        #[cfg(not(target_arch = "wasm32"))]
        let sprite_gen_init = if !cfg!(test)
            && let (Some(archive), Some(cache_dir)) =
                (tfl_tags.clone(), crate::sprite_interp::cache_dir("tfl"))
            && sprite_cache_overlay_needed(
                &archive,
                &cache_dir,
                crate::sprite_interp::installed(),
                setup.view.sprite_interpolation,
            ) {
            Some((archive, cache_dir))
        } else {
            None
        };
        #[cfg(not(target_arch = "wasm32"))]
        let defer_game = sprite_gen_init.is_some();
        #[cfg(target_arch = "wasm32")]
        let defer_game = false;
        let (menus, game, pending_game) = if opens_menus(args) {
            let dir = game_dir
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("TFL menus: no TFL data folder"))?;
            (
                Some(Menus::new(
                    dir,
                    args,
                    setup.audio.clone(),
                    tfl_tags.clone(),
                )?),
                None,
                None,
            )
        } else if defer_game {
            let map = map.ok_or_else(|| anyhow::anyhow!("TFL: no map loaded"))?;
            (None, None, Some((map, replay)))
        } else {
            let map = map.ok_or_else(|| anyhow::anyhow!("TFL: no map loaded"))?;
            (
                None,
                Some(GameView::new_with_tags(
                    args,
                    &setup.view,
                    map,
                    replay,
                    tfl_tags.clone(),
                )),
                None,
            )
        };
        #[cfg(not(target_arch = "wasm32"))]
        let sprite_gen = sprite_gen_init.map(|(archive, cache_dir)| SpriteCacheOverlay {
            phase: SpriteCachePhase::Prompt {
                archive,
                cache_dir,
                prompt: None,
            },
            gpu: None,
            pending_game,
            events: Vec::new(),
            modifiers: ModifiersState::empty(),
            is_integrated_or_cpu: false,
        });
        #[cfg(target_arch = "wasm32")]
        let _ = pending_game;
        let cursor = tfl_tags.as_deref().and_then(tfl_cursor_from_archive);
        if cursor.is_none() {
            info!("TFL: no cursor in the interface collection; the system's shows");
        }
        let system_arrow = shows_system_cursor(cursor.is_some());
        Ok(Self {
            args: args.clone(),
            audio: setup.audio,
            system_arrow,
            cursor: cursor.map(SoftwareCursor::new),
            mouse: None,
            ui: None,
            depth: None,
            scene_scale: None,
            size: (args.width, args.height),
            exit: false,
            load: LoadFlow::Idle,
            fade: None,
            game,
            report_backdrop: None,
            menus,
            controls,
            keys: HeldKeys::default(),
            caps_lock_key: Default::default(),
            menu_filter: setup.menu_filter,
            cutscene_filter: setup.cutscene_filter,
            ui_filter: setup.view.ui_filter,
            view: setup.view,
            wheel: Default::default(),
            wheel_notches: Default::default(),
            last_tick: Instant::now(),
            started: Instant::now(),
            parts: args
                .frame_budget
                .map(|s| tfl_frame_parts::FrameParts::new(s, args.frame_budget_wait)),
            quit_cache: QuitDialogCache::new(tfl_tags.clone()),
            tfl_tags,
            held_actions: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            sprite_gen,
        })
    }

    pub(super) fn start_network_game(&mut self, net: Box<crate::tfl_net::TflNetWindow>) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(overlay) = self.sprite_gen.take()
            && let Some((map, replay)) = overlay.pending_game
        {
            self.game = Some(GameView::new_with_tags(
                &self.args,
                &self.view,
                map,
                replay,
                self.tfl_tags.clone(),
            ));
        }
        let Some(view) = self.game.as_mut() else {
            tracing::error!("TFL network game: no map to play it on");
            return;
        };
        let p = &net.play.new_game.parameters;
        let level = (p.mesh, p.difficulty);
        println!(
            "TFL network game: {} (game type {}, difficulty {}), local player {} of {}",
            view.map.mesh_name,
            p.game_type,
            p.difficulty,
            net.play.new_game.local_player,
            net.play.new_game.players.len()
        );
        view.live = Some(Live::start(
            view,
            LiveGame::Net(net),
            &self.args,
            self.audio.clone(),
            level,
        ));
        view.film_end = None;
        self.keys = HeldKeys::default();
        self.last_tick = Instant::now();
    }

    pub(super) fn window_title(&self) -> String {
        let Some(game) = &self.game else {
            return "Myth: The Fallen Lords".to_string();
        };
        let mut t = format!("Myth: The Fallen Lords - {}", game.map.mesh_name);
        if let Some(live) = &game.live {
            t += &match live.game.stop() {
                None => format!(" - tick {}", live.game.tick()),
                Some(s) => format!(" - stopped at tick {}: {s}", live.game.tick()),
            };
            if live.game.is_net() {
                t += " (network game)";
            } else if game.quit.is_some() || game.paused {
                t += " (paused)";
            }
            return t;
        }
        if let Some(r) = &game.replay {
            t += &format!(" - {}", r.status());
            if r.stop().is_none() {
                if game.paused || game.quit.is_some() {
                    t += " (paused)";
                } else if game.speed.speed() != mandrake_sim::game_speed::NORMAL_SPEED {
                    t += &format!(" ({}/256 speed)", game.speed.speed());
                }
            }
        }
        t
    }

    pub(super) fn load_clock(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub(super) fn step_load(&mut self) {
        let now = self.load_clock();
        if matches!(self.load, LoadFlow::Idle) && self.game.is_none() {
            let launch = self.menus.as_mut().and_then(Menus::frame);
            match launch {
                Some(TflLaunch::Quit) => self.launch(TflLaunch::Quit),
                Some(launch)
                    if self
                        .menus
                        .as_mut()
                        .is_some_and(|m| std::mem::take(&mut m.on_black)) =>
                {
                    self.load = LoadFlow::Start(launch);
                }
                Some(launch) => {
                    if let Some(menus) = self.menus.as_mut() {
                        menus.fade_sound();
                    }
                    self.load = LoadFlow::begin(launch, now);
                }
                None => {}
            }
        } else if let Some(menus) = self.menus.as_mut() {
            menus.events.clear();
            let now_ms = menus.now_ms();
            menus.sound.update(now_ms);
        }
        match self.load.step(now) {
            LoadWork::Start(launch) => {
                self.game = None;
                self.launch(launch);
            }
            LoadWork::Loaded => {
                self.last_tick = Instant::now();
                let net = self
                    .game
                    .as_ref()
                    .and_then(|g| g.live.as_ref())
                    .is_some_and(|l| l.game.is_net());
                if let Some(menus) = self.menus.as_mut()
                    && self.game.is_some()
                    && !net
                {
                    menus
                        .session
                        .game_event(mandrake_session::GameEvent::Loaded);
                }
            }
            LoadWork::AttachGpu => {
                if self.game.as_ref().is_some_and(|g| g.restoring.is_some()) {
                    self.load.restore();
                    self.restore_step();
                }
            }
            LoadWork::Restore => self.restore_step(),
            LoadWork::None | LoadWork::ForMap | LoadWork::PollLoad { .. } => {}
        }
    }

    pub(super) fn restore_step(&mut self) {
        let (Some(game), Some(menus)) = (self.game.as_mut(), self.menus.as_mut()) else {
            self.load.restored();
            return;
        };
        let Some(end) = game.restoring else {
            self.load.restored();
            return;
        };
        let replay = &mut game.replay;
        let step = game
            .live
            .as_mut()
            .and_then(|l| l.game.solo_mut())
            .map(|live| {
                live.restore_step(replay, end, RESTORE_FRAME_BUDGET)
                    .map(|over| (over, live.tick()))
            });
        match step {
            Some(Ok((over, tick))) => {
                menus
                    .session
                    .game_event(mandrake_session::GameEvent::Restoring { ticks: tick });
                if over {
                    println!("TFL game: restored to tick {tick}");
                    game.restoring = None;
                    game.motion_tick = None;
                    if let Some(mut old) = game.live.take() {
                        old.sound.stop();
                        let at = (old.level, old.difficulty);
                        let live = Live::start(game, old.game, &self.args, self.audio.clone(), at);
                        game.live = Some(live);
                    }
                    self.load.restored();
                }
                let now_ms = menus.now_ms();
                let input = MenuInput {
                    events: &[],
                    now_ms,
                    shift: false,
                    ctrl: false,
                    g_held: false,
                    music_busy: false,
                };
                let _ = menus.dialogs.frame(&menus.session, &input);
            }
            Some(Err(e)) => self.restore_failed(e),
            None => self.restore_failed("not a solo game".to_owned()),
        }
    }

    pub(super) fn snapshot_read(&mut self, gpu: &Gpu<'_>, _size: (u32, u32)) {
        let (Some(game), Some(menus)) = (self.game.as_mut(), self.menus.as_mut()) else {
            return;
        };
        let Some(copy) = game.snapshot_copy.take() else {
            return;
        };
        let snapshot = copy
            .and_then(|c| c.read(gpu.device).ok())
            .map(|(size, pixels)| {
                crate::app::save_game::snapshot_of_frame(
                    size,
                    &pixels.to_rgba8(),
                    (0, 0, size.0, size.1),
                )
            });
        if snapshot.is_none() {
            tracing::warn!("TFL game: the frame couldn't be read for the snapshot");
        }
        let lines = tfl_menu::snapshot_drawn(
            &mut menus.session,
            &mut game.snapshots,
            snapshot,
            tfl_live::save::saves_dir().as_deref(),
        );
        if let Some(hud) = game.hud.as_mut() {
            for line in &lines {
                hud.print(line.as_bytes());
            }
        }
    }

    pub(super) fn restore_failed(&mut self, error: String) {
        tracing::error!("TFL menus: the save didn't restore: {error}");
        self.load = LoadFlow::Idle;
        self.end_live_game();
        self.game = None;
        #[cfg(not(target_arch = "wasm32"))]
        let message = error.clone();
        crate::crash_report::record_sim_stop("tfl_restore_failed", &error, None);
        crate::crash_report::enter_menu("tfl");
        if let Some(menus) = self.menus.as_mut() {
            menus.clear_held_input();
            menus
                .session
                .game_event(mandrake_session::GameEvent::LoadFailed(error));
            menus.dialogs.reset();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if crate::folder_picker::allows_native_dialogs(&self.args) {
            crate::folder_picker::show_error_dialog("Failed to load level", &message);
        }
    }

    pub(super) fn launch(&mut self, launch: TflLaunch) {
        if let TflLaunch::Net(mesh) = launch {
            self.launch_network_game(mesh);
            return;
        }
        let Some(menus) = self.menus.as_mut() else {
            return;
        };
        let Some(dir) = menus.session.tfl().map(|t| t.game_dir.clone()) else {
            return;
        };
        let loaded = match &launch {
            TflLaunch::Quit => {
                println!("TFL menus: Quit");
                self.exit = true;
                return;
            }
            TflLaunch::Net(_) => unreachable!("launched above"),
            TflLaunch::Level { .. } | TflLaunch::Restore(_) => {
                let started = match &launch {
                    TflLaunch::Level { level, difficulty } => {
                        println!("TFL menus: level {level} at difficulty {difficulty}");
                        load_tfl_map(&dir, None, Some(level.as_str().trim_end())).map(|mut map| {
                            let mut game = tfl_live::film::SoloGame::now(*level, *difficulty);
                            let script = tfl_live::LiveScript::from_env(*level);
                            if let Some(s) = &script {
                                game.seed = s.seed;
                                game.difficulty = s.difficulty;
                            }
                            let carry = tfl_menu::carry(&menus.session);
                            let (mut live, replay) =
                                tfl_live::TflLive::start_with(&dir, &mut map, game, &carry);
                            if let Some(s) = script {
                                live.follow(s);
                            }
                            (map, live, replay, None)
                        })
                    }
                    TflLaunch::Restore(path) => {
                        println!("TFL menus: restoring {}", path.display());
                        tfl_live::save::read_save_bytes(path)
                            .ok()
                            .and_then(|b| tfl_live::save::TflSave::from_bytes(&b))
                            .and_then(|saved| saved.game().map(|g| (saved, g)))
                            .ok_or_else(|| anyhow::anyhow!("{} isn't a TFL save", path.display()))
                            .and_then(|(saved, game)| {
                                let mut map =
                                    load_tfl_map(&dir, None, Some(game.mesh.as_str().trim_end()))?;
                                let (live, replay, end) =
                                    tfl_live::TflLive::begin_restore(&dir, &mut map, &saved)
                                        .map_err(anyhow::Error::msg)?;
                                Ok((map, live, replay, Some((saved.carry(), end))))
                            })
                    }
                    _ => unreachable!("matched above"),
                };
                match started {
                    Ok((map, mut live, replay, restored)) => {
                        let (level, difficulty) = (live.game.mesh, live.game.difficulty);
                        let restoring = restored.map(|(carry, end)| {
                            menus.session.tfl_restored(Box::new(carry));
                            end
                        });
                        live.record_to(tfl_live::our_films_dir());
                        menus.sound.stop();
                        let mut view = GameView::new_with_tags(
                            &self.args,
                            &self.view,
                            map,
                            replay,
                            self.tfl_tags.clone(),
                        );
                        view.live = Some(Live::start(
                            &view,
                            LiveGame::Solo(live),
                            &self.args,
                            self.audio.clone(),
                            (level, difficulty),
                        ));
                        view.replay_theater = None;
                        view.film_end = None;
                        view.restoring = restoring;
                        self.game = Some(view);
                        tfl_menu::list_saves(
                            &mut menus.session,
                            tfl_live::save::saves_dir().as_deref(),
                        );
                        self.keys = HeldKeys::default();
                        self.last_tick = Instant::now();
                        return;
                    }
                    Err(e) => Err(e),
                }
            }
            TflLaunch::Film(path) => {
                println!("TFL menus: replaying {}", path.display());
                load_tfl_map(&dir, Some(path), None).map(|m| {
                    let replay = TflReplay::new(&dir, &m);
                    (m, replay)
                })
            }
        };
        match loaded {
            Ok((map, replay)) => {
                menus.sound.stop();
                self.game = Some(GameView::new_with_tags(
                    &self.args,
                    &self.view,
                    map,
                    replay,
                    self.tfl_tags.clone(),
                ));
                self.keys = HeldKeys::default();
                self.last_tick = Instant::now();
            }
            Err(e) => {
                let message = format!("{e:#}");
                tracing::error!("TFL menus: {message}");
                crate::crash_report::record_sim_stop("tfl_load_failed", &message, None);
                menus
                    .session
                    .game_event(mandrake_session::GameEvent::LoadFailed(message.clone()));
                menus.dialogs.reset();
                #[cfg(not(target_arch = "wasm32"))]
                if crate::folder_picker::allows_native_dialogs(&self.args) {
                    crate::folder_picker::show_error_dialog("Failed to load level", &message);
                }
            }
        }
    }

    pub(super) fn launch_network_game(&mut self, mesh: FourCC) {
        let Some(menus) = self.menus.as_mut() else {
            return;
        };
        let Some(dir) = menus.session.tfl().map(|t| t.game_dir.clone()) else {
            return;
        };
        println!("TFL menus: the network game's map {mesh}");
        match menus.net.take_game(&self.args, &dir) {
            Ok((net, map, replay)) => {
                menus.sound.stop();
                menus
                    .session
                    .game_event(mandrake_session::GameEvent::Loaded);
                self.game = Some(GameView::new_with_tags(
                    &self.args,
                    &self.view,
                    map,
                    replay,
                    self.tfl_tags.clone(),
                ));
                self.start_network_game(net);
            }
            Err(e) => {
                let message = format!("{e:#}");
                tracing::error!("TFL menus: the network game's map: {message}");
                crate::crash_report::record_sim_stop("tfl_net_load_failed", &message, None);
                menus
                    .session
                    .game_event(mandrake_session::GameEvent::LoadFailed(message.clone()));
                let _ = menus.pump(None);
                menus.dialogs.reset();
                #[cfg(not(target_arch = "wasm32"))]
                if crate::folder_picker::allows_native_dialogs(&self.args) {
                    crate::folder_picker::show_error_dialog("Failed to load level", &message);
                }
            }
        }
    }

    pub(super) fn net_game_to_menus(&mut self, report: Option<mandrake_session::PostgameReport>) {
        let Some(menus) = self.menus.as_mut() else {
            return;
        };
        let Some(mut live) = self.game.as_mut().and_then(|g| g.live.take()) else {
            return;
        };
        live.sound.stop();
        let LiveGame::Net(net) = live.game else {
            return;
        };
        let game = self.game.take();
        menus.clear_held_input();
        menus.dialogs.reset();
        menus.net.hold(net);
        if let Some(report) = report {
            let next = game.as_ref().and_then(|g| {
                let header = g
                    .map
                    .tag(b"mesh", g.map.mesh.mesh_id)
                    .and_then(|d| tfl_menu::TflLevelHeader::from_mesh(&d))?;
                match report.end_code {
                    1 => header.next,
                    2 => header.alternative,
                    _ => None,
                }
            });
            if let Some(next) =
                next.filter(|&n| Some(n) != game.as_ref().map(|g| g.map.mesh.mesh_id))
            {
                println!("TFL network game: the next map is {next}");
                menus.session.game_event(mandrake_session::GameEvent::Net(
                    mandrake_session::net::NetEvent::NextMap(next),
                ));
            }
            menus
                .session
                .game_event(mandrake_session::GameEvent::MapOver {
                    report,
                    veterans: Vec::new(),
                });
        } else {
            println!("TFL network game: back to the menus");
        }
        let _ = menus.pump(None);
    }

    pub(super) fn finish_game(&mut self) {
        let net = self
            .game
            .as_mut()
            .and_then(|g| g.live.as_mut())
            .and_then(|l| l.game.net_mut());
        let menus_net = self.menus.is_some();
        if let Some(net) = net {
            if net.reported && !menus_net {
                if net.may_leave() {
                    self.end_live_game();
                    self.exit = true;
                }
                return;
            }
            net.reported = true;
        }
        let is_net = self
            .game
            .as_ref()
            .and_then(|g| g.live.as_ref())
            .is_some_and(|l| l.game.is_net());
        let carry = self
            .game
            .as_mut()
            .filter(|g| g.live.is_some())
            .and_then(|g| g.replay.as_mut())
            .and_then(TflReplay::sim_mut)
            .map(|sim| {
                let stats = sim.epilogue().ok().flatten();
                (stats, tfl_live::TflCarry::at_map_end(sim))
            });
        let Some(game) = self.game.as_ref() else {
            return;
        };
        let tick = game.replay.as_ref().map_or(0, TflReplay::tick);
        let reason = game
            .replay
            .as_ref()
            .and_then(TflReplay::sim)
            .map_or(0, |s| s.map_actions.game.end_reason);
        let alternative = game
            .map
            .tag(b"mesh", game.map.mesh.mesh_id)
            .and_then(|d| tfl_menu::TflLevelHeader::from_mesh(&d))
            .is_some_and(|h| h.alternative.is_some());
        let word = match reason {
            0 => "no end",
            _ => crate::carnage_report::result_word(reason, alternative),
        };
        println!(
            "TFL game over at tick {tick}: {word} (end code {reason}) on {}",
            game.map.mesh_name
        );
        let live = game.live.as_ref().map(|l| (l.level, l.difficulty));
        let level = live.map_or(game.map.mesh.mesh_id, |l| l.0);
        let difficulty = live.map_or(0, |l| l.1);
        let sim = game.replay.as_ref().and_then(TflReplay::sim);
        let pages = sim
            .filter(|s| is_net || s.game_options & mandrake_common::game_options::COOPERATIVE == 0)
            .and_then(|s| tfl_menu::carnage_pages(&game.map.archive, s));
        let make_report = |film: bool, report_pages| mandrake_session::PostgameReport {
            map: mandrake_session::Text(game.map.mesh_name.clone().into_bytes()),
            result_word: mandrake_session::Text(word.as_bytes().to_vec()),
            end_tick: tick as i32,
            end_code: reason,
            film,
            pages: report_pages,
            ..mandrake_session::PostgameReport::default()
        };
        let film_report =
            (live.is_none() && pages.is_some()).then(|| make_report(true, pages.clone()));
        let (stats, carry) = match carry {
            Some((stats, carry)) => (stats, Some(carry)),
            None => (
                game.replay
                    .as_ref()
                    .and_then(TflReplay::sim)
                    .and_then(|s| s.epilogue().ok().flatten()),
                None,
            ),
        };
        if let Some(stats) = &stats {
            let page = tfl_menu::epilogue_page(&game.map.archive, level, difficulty, stats);
            let mut out = std::io::stdout().lock();
            let _ = crate::carnage_report::write_epilogue(&mut out, &page);
        }
        if is_net {
            if menus_net {
                let mut report = make_report(false, pages);
                if let (Some(stats), Some(menus)) = (&stats, self.menus.as_ref())
                    && let Some(tfl) = menus.session.tfl()
                {
                    report.epilogue = Some(tfl_menu::epilogue_page(
                        &tfl.archive,
                        level,
                        difficulty,
                        stats,
                    ));
                }
                self.net_game_to_menus(Some(report));
            }
            return;
        }
        let now = self.load_clock();
        match (live, self.menus.is_some()) {
            (Some((level, difficulty)), true) => {
                self.end_live_game();
                self.game = None;
                let menus = self.menus.as_mut().expect("the menus");
                menus.clear_held_input();
                menus.dialogs.reset();
                match carry {
                    Some(Ok(carry)) => menus.session.tfl_map_over(Box::new(carry)),
                    Some(Err(stop)) => {
                        tracing::error!("TFL game: the veterans weren't kept: {stop}")
                    }
                    None => {}
                }
                let page = stats
                    .as_ref()
                    .zip(menus.session.tfl())
                    .map(|(s, tfl)| tfl_menu::epilogue_page(&tfl.archive, level, difficulty, s));
                menus
                    .session
                    .tfl_level_over(level, difficulty, reason, page);
                if let Some(launch) =
                    tfl_menu::take_launch(&mut menus.session, menus.progress.as_ref())
                {
                    self.load = LoadFlow::begin(launch, now);
                }
            }
            (None, true) => {
                let mut game = self.game.take();
                if let Some(sound) = game.as_mut().and_then(|g| g.film_sound.as_mut()) {
                    sound.stop();
                }
                if film_report.is_some() {
                    println!("TFL film: the carnage report (pocr)");
                    self.report_backdrop = game.map(|mut g| {
                        g.hover_frames = false;
                        g.quit = None;
                        g
                    });
                }
                let menus = self.menus.as_mut().expect("the menus");
                menus.clear_held_input();
                menus.session.tfl_film_over(film_report);
                menus.dialogs.reset();
            }
            (_, false) => {
                self.end_live_game();
                self.exit = true;
            }
        }
    }

    pub(super) fn leave_game(&mut self) {
        self.end_live_game();
        self.game = None;
        match self.menus.as_mut() {
            Some(menus) => {
                menus.clear_held_input();
                menus.session.tfl_back_to_menu();
                menus.dialogs.reset();
                crate::crash_report::enter_menu("tfl");
            }
            None => self.exit = true,
        }
    }

    pub(super) fn end_live_game(&mut self) {
        let Some(live) = self.game.as_mut().and_then(|g| g.live.as_mut()) else {
            return;
        };
        live.sound.stop();
        let LiveGame::Solo(solo) = &mut live.game else {
            if let Some(LiveGame::Net(net)) = self
                .game
                .as_mut()
                .and_then(|g| g.live.take())
                .map(|l| l.game)
            {
                net.leave();
            }
            return;
        };
        match solo.write_film() {
            Some(Ok(path)) => println!(
                "TFL game: ended at tick {}; recorded as {}",
                solo.tick(),
                path.display()
            ),
            Some(Err(e)) => tracing::error!("TFL game: the film wasn't saved: {e}"),
            None => tracing::error!("TFL game: no folder for the film"),
        }
    }

    pub(super) fn quit_frame(&mut self) {
        let now = self.started.elapsed().as_millis() as u64;
        let Some(menus) = self.menus.as_mut() else {
            self.net_quit_frame(now);
            return;
        };
        let Some(game) = self.game.as_mut() else {
            return;
        };
        if let Some(net) = game.live.as_mut().and_then(|l| l.game.net_mut()) {
            for event in net.play.take_session_events() {
                menus
                    .session
                    .game_event(mandrake_session::GameEvent::Net(event));
            }
            let may_open = game.quit.is_none()
                && matches!(
                    menus.session.screen(),
                    mandrake_session::Screen::Playing { overlay: None }
                );
            for event in net.trading_events(game.replay.as_ref(), may_open) {
                menus
                    .session
                    .game_event(mandrake_session::GameEvent::Net(event));
            }
        }
        let trading = matches!(
            menus.session.screen(),
            mandrake_session::Screen::Playing {
                overlay: Some(mandrake_session::Overlay::UnitTrading(_))
            }
        );
        if trading && game.quit.is_none() {
            let dir = menus.session.tfl().map(|t| t.game_dir.clone());
            game.quit = Self::open_quit_dialog(&mut self.quit_cache, dir);
            println!("TFL network game: untr open");
        }
        if let Some(quit) = game.quit.as_mut() {
            let events = std::mem::take(&mut game.quit_events);
            for action in quit.frame(&menus.session, &events, now) {
                menus.session.act(action);
            }
        }
        let launch = match game.live.as_ref().and_then(|l| l.game.solo()) {
            Some(live) => tfl_menu::take_game_requests(
                &mut menus.session,
                menus.progress.as_ref(),
                live,
                tfl_live::save::saves_dir,
                &mut game.snapshots,
            ),
            None => {
                let net = game.live.as_mut().and_then(|l| l.game.net_mut());
                menus.pump(net)
            }
        };
        let is_net = game.live.as_ref().is_some_and(|l| l.game.is_net());
        if is_net
            && launch.is_none()
            && matches!(menus.session.screen(), mandrake_session::Screen::Net(_))
        {
            self.net_game_to_menus(None);
            return;
        }
        let screen = menus.session.screen();
        let playing = matches!(screen, mandrake_session::Screen::Playing { .. });
        let loading = matches!(
            screen,
            mandrake_session::Screen::Loading(_) | mandrake_session::Screen::Restoring(_)
        );
        let open = matches!(
            screen,
            mandrake_session::Screen::Playing { overlay: Some(_) }
        );
        if launch.is_none() && (playing || loading) {
            if !open && game.quit.is_some() {
                println!("TFL game: resumed");
                Self::close_quit_dialog(&mut self.quit_cache, &mut game.quit);
                if let Some(live) = game.live.as_mut() {
                    live.mouse = Mouse {
                        cursor: live.mouse.cursor,
                        ..Mouse::default()
                    };
                }
            }
            return;
        }
        if self.load.drop_game(launch.is_some()) {
            println!("TFL game: Quit");
            self.leave_game();
        } else if let Some(launch) = launch {
            println!("TFL game: ended for {launch:?}");
            menus.dialogs.reset();
            Self::close_quit_dialog(&mut self.quit_cache, &mut game.quit);
            self.end_live_game();
            self.load = LoadFlow::begin(launch, self.load_clock());
        }
    }

    pub(super) fn net_quit_frame(&mut self, now: u64) {
        let Some(game) = self.game.as_mut() else {
            return;
        };
        if Self::net_trade_frame(game, &self.args, &mut self.quit_cache, now) {
            return;
        }
        let (Some(quit), Some(paused)) = (game.quit.as_mut(), game.net_pause.as_ref()) else {
            return;
        };
        let events = std::mem::take(&mut game.quit_events);
        let screen = mandrake_session::Screen::Playing {
            overlay: Some(mandrake_session::Overlay::Paused(paused)),
        };
        let actions = quit.frame_screen(&screen, &events, now);
        for action in actions {
            match action {
                mandrake_session::Action::Resume => {
                    println!("TFL network game: the quit dialog closed");
                    Self::close_quit_dialog(&mut self.quit_cache, &mut game.quit);
                    game.net_pause = None;
                    if let Some(live) = game.live.as_mut() {
                        live.mouse = Mouse {
                            cursor: live.mouse.cursor,
                            ..Mouse::default()
                        };
                    }
                    return;
                }
                mandrake_session::Action::QuitToMenu => {
                    println!("TFL network game: Quit");
                    self.leave_game();
                    return;
                }
                other => tracing::debug!(?other, "TFL network game: not in its quit dialog"),
            }
        }
    }

    pub(super) fn net_trade_frame(
        game: &mut GameView,
        args: &Args,
        quit_cache: &mut QuitDialogCache,
        now: u64,
    ) -> bool {
        use mandrake_session::net::NetEvent;
        let Some(net) = game.live.as_mut().and_then(|l| l.game.net_mut()) else {
            return false;
        };
        for event in net.trading_events(game.replay.as_ref(), game.quit.is_none()) {
            match event {
                NetEvent::UnitTrading(trade) => {
                    let dir = crate::tfl_game::chosen_game(args).1;
                    game.quit = Self::open_quit_dialog(quit_cache, dir);
                    if game.quit.is_some() {
                        game.net_trade = Some(*trade);
                        println!("TFL network game: untr open");
                    }
                }
                NetEvent::TradingOver => {
                    if let Some(trade) = game.net_trade.take() {
                        net.trade_units(&trade.counts);
                        Self::close_quit_dialog(quit_cache, &mut game.quit);
                        println!("TFL network game: untr closed at the planning time's end");
                    }
                }
                _ => {}
            }
        }
        let (Some(quit), Some(trade)) = (game.quit.as_mut(), game.net_trade.as_mut()) else {
            return false;
        };
        let events = std::mem::take(&mut game.quit_events);
        let actions = quit.frame_screen(
            &mandrake_session::Screen::Playing {
                overlay: Some(mandrake_session::Overlay::UnitTrading(trade)),
            },
            &events,
            now,
        );
        for action in actions {
            match action {
                mandrake_session::Action::SetTradeCounts(counts)
                    if counts.len() == trade.counts.len() =>
                {
                    trade.counts = counts;
                }
                mandrake_session::Action::Ok | mandrake_session::Action::Cancel => {
                    if action == mandrake_session::Action::Ok {
                        net.trade_units(&trade.counts);
                    }
                    println!("TFL network game: untr closed ({action:?})");
                    Self::close_quit_dialog(quit_cache, &mut game.quit);
                    game.net_trade = None;
                    return false;
                }
                other => tracing::debug!(?other, "TFL network game: not in untr"),
            }
        }
        true
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn disable_tfl_sprite_interpolation(&mut self) {
        self.view.sprite_interpolation = false;
        crate::sprite_interp::install(false);
        if let Some(path) = crate::settings::user_settings_path()
            && let Err(e) = crate::settings::save_tfl_sprite_interpolation(&path, false)
        {
            tracing::warn!(
                "TFL: failed saving sprite_interpolation = false to {}: {e}",
                path.display()
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn finish_sprite_cache_overlay(&mut self) {
        let pending = self.sprite_gen.take().and_then(|o| o.pending_game);
        if let Some((map, replay)) = pending {
            self.game = Some(GameView::new_with_tags(
                &self.args,
                &self.view,
                map,
                replay,
                self.tfl_tags.clone(),
            ));
        }
        self.last_tick = Instant::now();
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn draw_overlay_cursor(&mut self, frame: &mut SceneFrame<'_>) {
        if let (Some(cursor), Some(at)) = (self.cursor.as_mut(), self.mouse) {
            let ui_filter = frame.ui.filter(self.ui_filter).into();
            cursor.draw(
                frame.device,
                frame.queue,
                frame.formats.interface,
                frame.encoder,
                frame.interface,
                &frame.ui,
                at,
                ui_filter,
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn sprite_cache_event(&mut self, event: &WindowEvent) {
        let Some(overlay) = self.sprite_gen.as_mut() else {
            return;
        };
        let fit = CanvasFit::new(self.size, CANVAS);
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = fit.to_canvas(position.x.floor() as i32, position.y.floor() as i32);
                overlay.events.push(UiEvent::PointerMoved { x, y });
            }
            WindowEvent::ModifiersChanged(m) => overlay.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                let pressed = event.state == ElementState::Pressed;
                crate::app::shell_menu::key_events(
                    event.physical_key,
                    pressed,
                    event.repeat,
                    event.text.as_deref(),
                    overlay.modifiers,
                    &mut overlay.events,
                );
            }
            WindowEvent::Focused(false) => {
                overlay.modifiers = ModifiersState::empty();
            }
            other => overlay
                .events
                .extend(crate::app::shell_menu::ui_event(other)),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn step_sprite_cache_gen(&mut self, frame: &mut SceneFrame<'_>) -> bool {
        let now_ms = self.started.elapsed().as_millis() as u64;
        let menu_filter = self.menu_filter;
        let Some(overlay) = self.sprite_gen.as_mut() else {
            return false;
        };
        let events = std::mem::take(&mut overlay.events);

        enum Action {
            Continue,
            StartBuild,
            SkipOrCancel,
            Finish,
        }

        let action = match &mut overlay.phase {
            SpriteCachePhase::Prompt {
                archive, prompt, ..
            } => {
                if prompt.is_none() {
                    *prompt = mandrake_dialogs::tfl::TflSpriteCachePrompt::new(
                        std::sync::Arc::clone(archive),
                        overlay.is_integrated_or_cpu,
                    );
                }
                let Some(prompt_dialog) = prompt.as_mut() else {
                    self.finish_sprite_cache_overlay();
                    return false;
                };
                match prompt_dialog.handle_events(&events, now_ms) {
                    Some(mandrake_dialogs::tfl::SpriteCachePromptChoice::BuildCache) => {
                        Action::StartBuild
                    }
                    Some(mandrake_dialogs::tfl::SpriteCachePromptChoice::Skip) => {
                        Action::SkipOrCancel
                    }
                    None => {
                        let menu_gpu = overlay.gpu.get_or_insert_with(|| {
                            MenuGpu::new(&InterfaceFrame {
                                device: frame.device,
                                queue: frame.queue,
                                encoder: frame.encoder,
                                target: frame.interface,
                                format: frame.formats.interface,
                                size: frame.size,
                            })
                        });
                        menu_gpu.draw(
                            &mut InterfaceFrame {
                                device: frame.device,
                                queue: frame.queue,
                                encoder: frame.encoder,
                                target: frame.interface,
                                format: frame.formats.interface,
                                size: frame.size,
                            },
                            prompt_dialog.menu_canvas(),
                            menu_filter,
                        );
                        Action::Continue
                    }
                }
            }
            SpriteCachePhase::Generating {
                generator,
                screen,
                next_step_at,
            } => {
                if let Some(screen) = screen.as_mut()
                    && screen.handle_events(&events, now_ms)
                {
                    Action::SkipOrCancel
                } else {
                    let now = Instant::now();
                    let step = if now >= *next_step_at {
                        let step_start = Instant::now();
                        let res = generator.step(
                            frame.device,
                            frame.queue,
                            std::time::Duration::from_millis(25),
                        );
                        if matches!(res, crate::sprite_interp_gen::StepResult::Working) {
                            let cooldown = crate::sprite_interp_gen::adaptive_step_cooldown(
                                step_start.elapsed(),
                                overlay.is_integrated_or_cpu,
                            );
                            *next_step_at = Instant::now() + cooldown;
                        }
                        Some(res)
                    } else {
                        None
                    };
                    match step {
                        None | Some(crate::sprite_interp_gen::StepResult::Working) => {
                            let (status, frac) = generator.status();
                            if let Some(screen) = screen.as_mut() {
                                screen.update(&status, frac);
                                let menu_gpu = overlay.gpu.get_or_insert_with(|| {
                                    MenuGpu::new(&InterfaceFrame {
                                        device: frame.device,
                                        queue: frame.queue,
                                        encoder: frame.encoder,
                                        target: frame.interface,
                                        format: frame.formats.interface,
                                        size: frame.size,
                                    })
                                });
                                menu_gpu.draw(
                                    &mut InterfaceFrame {
                                        device: frame.device,
                                        queue: frame.queue,
                                        encoder: frame.encoder,
                                        target: frame.interface,
                                        format: frame.formats.interface,
                                        size: frame.size,
                                    },
                                    screen.menu_canvas(),
                                    menu_filter,
                                );
                            }
                            Action::Continue
                        }
                        Some(crate::sprite_interp_gen::StepResult::Done { generated, elapsed }) => {
                            println!(
                                "TFL: generated {generated} sprite interpolation cache files in {:.2}s",
                                elapsed.as_secs_f64()
                            );
                            Action::Finish
                        }
                        Some(crate::sprite_interp_gen::StepResult::Failed(err)) => {
                            tracing::warn!(
                                "TFL: sprite interpolation cache generation failed ({err}); continuing with drawn frames"
                            );
                            Action::Finish
                        }
                    }
                }
            }
        };

        match action {
            Action::Continue => {
                self.draw_overlay_cursor(frame);
                true
            }
            Action::StartBuild => {
                let Some(overlay) = self.sprite_gen.as_mut() else {
                    return false;
                };
                let (archive, cache_dir) = match &overlay.phase {
                    SpriteCachePhase::Prompt {
                        archive, cache_dir, ..
                    } => (std::sync::Arc::clone(archive), cache_dir.clone()),
                    SpriteCachePhase::Generating { .. } => return true,
                };
                let Some(generator) = crate::sprite_interp_gen::TflSpriteCacheGen::start(
                    std::sync::Arc::clone(&archive),
                    cache_dir,
                ) else {
                    self.finish_sprite_cache_overlay();
                    return false;
                };
                let mut screen = mandrake_dialogs::tfl::TflProgressScreen::new(archive);
                let (status, frac) = generator.status();
                if let Some(screen) = screen.as_mut() {
                    screen.update(&status, frac);
                    let menu_gpu = overlay.gpu.get_or_insert_with(|| {
                        MenuGpu::new(&InterfaceFrame {
                            device: frame.device,
                            queue: frame.queue,
                            encoder: frame.encoder,
                            target: frame.interface,
                            format: frame.formats.interface,
                            size: frame.size,
                        })
                    });
                    menu_gpu.draw(
                        &mut InterfaceFrame {
                            device: frame.device,
                            queue: frame.queue,
                            encoder: frame.encoder,
                            target: frame.interface,
                            format: frame.formats.interface,
                            size: frame.size,
                        },
                        screen.menu_canvas(),
                        menu_filter,
                    );
                }
                overlay.phase = SpriteCachePhase::Generating {
                    generator: Box::new(generator),
                    screen,
                    next_step_at: Instant::now(),
                };
                self.draw_overlay_cursor(frame);
                true
            }
            Action::SkipOrCancel => {
                self.disable_tfl_sprite_interpolation();
                self.finish_sprite_cache_overlay();
                false
            }
            Action::Finish => {
                self.finish_sprite_cache_overlay();
                false
            }
        }
    }
}

pub(super) fn draw_menus(
    gpu: &Gpu<'_>,
    menus: &mut Menus,
    encoder: &mut wgpu::CommandEncoder,
    target: &wgpu::TextureView,
    size: (u32, u32),
    cutscene_filter: InterfaceFilter,
) {
    drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("TFL Menus Clear"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    }));
    if let Some(playing) = menus.movie.as_mut() {
        if let Some(film) = playing.film.as_mut() {
            film.draw(
                gpu.device,
                gpu.queue,
                encoder,
                target,
                gpu.interface_format,
                size,
                cutscene_filter,
            );
        }
        return;
    }
    let menu_gpu = menus.gpu.get_or_insert_with(|| {
        MenuGpu::new(&InterfaceFrame {
            device: gpu.device,
            queue: gpu.queue,
            encoder,
            target,
            format: gpu.interface_format,
            size,
        })
    });
    menu_gpu.draw(
        &mut InterfaceFrame {
            device: gpu.device,
            queue: gpu.queue,
            encoder,
            target,
            format: gpu.interface_format,
            size,
        },
        menus.dialogs.menu_canvas(),
        gpu.menu_filter,
    );
}

pub(super) fn draw_quit(
    gpu: &Gpu<'_>,
    game: &mut GameView,
    encoder: &mut wgpu::CommandEncoder,
    target: &wgpu::TextureView,
    size: (u32, u32),
) {
    let Some(quit) = game.quit.as_ref() else {
        return;
    };
    let quit_gpu = game
        .quit_gpu
        .get_or_insert_with(|| LiveGpu::new(gpu.device, gpu.interface_format));
    quit_gpu.draw_quit(
        (gpu.device, gpu.queue),
        quit,
        encoder,
        (target, size),
        (gpu.menu_filter, gpu.ui),
    );
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn tfl_non_menu_startup_requires_map() {
        let args = Args::parse_from([
            "mandrake",
            "--game",
            "tfl",
            "--mesh",
            "01",
            "--tfl-data",
            "/nonexistent",
        ]);
        assert!(!opens_menus(&args));
        let setup = SceneSetup {
            audio: None,
            view: ViewSettings::of(&args),
            menu_filter: InterfaceFilter::Nearest,
            cutscene_filter: InterfaceFilter::Nearest,
        };
        let err = TflApp::new(&args, setup, None, None, Controls::default())
            .err()
            .expect("non-menu startup without map must error");
        assert!(err.to_string().contains("no map loaded"), "{err}");
    }
}
