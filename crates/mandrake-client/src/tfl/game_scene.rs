use crate::{tfl_frame_parts, tfl_input, tfl_live, tfl_menu, tfl_sound};

use super::scene::{TflFrame, TflMarkers, TflScene, start_camera};
use crate::app::game_scene::{FrameScene, GameScene, SceneFrame};
use crate::app::shell::ShellHost;
use crate::app::shell_game::LoadFlow;
use crate::app::view_settings::ViewSettings;
use crate::args::Args;
use crate::audio_out::AudioLink;
use crate::camera_control::MotionClock;
use crate::carnage_report::{EndStage, MapEnd};
use crate::controls::{ControlAction, HeldKeys};
use crate::move_marker::{LocalSprite, LocalSprites, TFL_MAX_LOCAL_SPRITES};
use crate::object_history::{self, FRACTION_ONE};
use crate::render_passes::WorldTargets;
use crate::tfl_game::TflReplay;
use crate::tfl_hud::{TflHud, TflHudSetup, TflHudView};
use crate::tfl_map::TflMap;
use crate::tfl_objects::TFL_CELL_SIZE;
use crate::ui_scale::UiScale;
use mandrake_common::FourCC;
use mandrake_dialogs::canvas::CanvasFit;
use mandrake_render::RenderPipelineConfig;
use mandrake_render::{InterfaceScaler, OverlayDraw, OverlayImage, OverlayLayer, OverlayRenderer};
use mandrake_session::UiEvent;
use mandrake_sim::game_speed::{GameMode, GameSpeed};
use mandrake_view::camera::Camera;
use mandrake_view::camera::{CameraState, ObserverController};
use mandrake_view::interface_picture::InterfaceFilter;
use mandrake_view::selection::state::{HoverPick, HoverTracker};
use std::time::Duration;

use crate::clock::Instant;
use tfl_frame_parts::Part;
use tfl_menu::dialogs::{CANVAS, TflDialogs, TflQuitDialog};
use tracing::{debug, info};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};

use super::input::*;
use super::shell::*;

pub(super) const TICK: Duration = Duration::from_micros(33_333);

pub(super) const CATCH_UP: Duration = Duration::from_millis(250);

pub(super) fn catch_up_from(last_tick: Instant, now: Instant) -> Instant {
    match now.checked_sub(CATCH_UP) {
        Some(earliest) if earliest > last_tick => earliest,
        _ => last_tick,
    }
}

pub(super) fn camera_alpha(since_tick: Duration) -> f32 {
    (since_tick.as_secs_f32() / TICK.as_secs_f32()).clamp(0.0, 1.0)
}

pub(super) struct Gpu<'a> {
    pub(super) device: &'a wgpu::Device,
    pub(super) queue: &'a wgpu::Queue,
    pub(super) interface_format: wgpu::TextureFormat,
    pub(super) ui: UiScale,
    pub(super) ui_filter: InterfaceFilter,
    pub(super) menu_filter: InterfaceFilter,
}

pub(super) struct GameView {
    pub(super) map: TflMap,
    pub(super) camera: Camera,
    pub(super) observer: ObserverController,
    pub(super) replay: Option<TflReplay>,
    pub(super) speed: GameSpeed,
    pub(super) volume_adjust: crate::audio_out::VolumeAdjuster,
    pub(super) paused: bool,
    pub(super) typed: tfl_input::TypedKeys,
    pub(super) presses: Vec<(ControlAction, bool)>,
    pub(super) obmo: ObmoCamera,
    pub(super) camera_control: crate::camera_control::CameraControl,
    pub(super) scene: Option<TflScene>,
    pub(super) live: Option<Live>,
    pub(super) quit: Option<TflQuitDialog>,
    pub(super) quit_events: Vec<UiEvent>,
    pub(super) net_pause: Option<mandrake_session::Paused>,
    pub(super) net_trade: Option<mandrake_session::screen::UnitTrading>,
    pub(super) modeless_press: bool,
    pub(super) quit_gpu: Option<LiveGpu>,
    pub(super) film_sound: Option<tfl_sound::TflLevelSound>,
    pub(super) hud: Option<TflHud>,
    pub(super) hud_gpu: Option<HudGpu>,
    pub(super) world: u64,
    pub(super) smooth: bool,
    pub(super) sound_rules: tfl_sound::TflSoundRules,
    pub(super) camera_before: CameraState,
    pub(super) render_camera: Camera,
    pub(super) motion: MotionClock,
    pub(super) motion_tick: Option<u32>,
    pub(super) fraction: i32,
    pub(super) film_end: Option<u32>,
    pub(super) end: MapEnd,
    pub(super) end_announced: bool,
    pub(super) hover_frames: bool,
    pub(super) hover: HoverTracker,
    pub(super) look: Option<super::scene::TflLook>,
    pub(super) settings_path: Option<std::path::PathBuf>,
    pub(super) snapshots: tfl_menu::TflSnapshots,
    pub(super) snapshot_copy: Option<Option<crate::screenshot::Readback>>,
    pub(super) restoring: Option<u32>,
    pub(super) film_ui: Option<tfl_input::FilmInterface>,
    pub(super) film_mouse: Mouse,
    pub(super) film_time: u64,
    pub(super) replay_theater:
        Option<crate::replay_hud::ReplayTheater<mandrake_tfl_sim::TflSimCheckpoint>>,
    pub(super) replay_tracker: super::replay_theater::TflReplayTracker,
}

pub(super) const RESTORE_FRAME_BUDGET: Duration = Duration::from_millis(100);

pub(super) const END_GAME_TICKS: i32 = 300;

pub(super) fn end_stage(replay: Option<&TflReplay>, film_end: Option<u32>) -> EndStage {
    let Some(sim) = replay
        .filter(|r| r.stop().is_none())
        .and_then(TflReplay::sim)
    else {
        return EndStage::Playing;
    };
    match sim.map_actions.game.ended_at {
        Some(at) => match END_GAME_TICKS - sim.tick.saturating_sub(at) as i32 {
            left if left <= 0 => EndStage::Over,
            left => EndStage::Live { ticks_left: left },
        },
        None if film_end.is_some_and(|end| sim.tick >= end) => EndStage::FilmFrozen,
        None => EndStage::Playing,
    }
}

pub(super) fn report_follows(game: &GameView) -> bool {
    game.live.is_none()
        && game
            .replay
            .as_ref()
            .and_then(TflReplay::sim)
            .is_some_and(|s| s.game_options & mandrake_common::game_options::COOPERATIVE == 0)
}

pub(super) fn steps_on(replay: Option<&TflReplay>, film_end: Option<u32>) -> bool {
    !matches!(
        end_stage(replay, film_end),
        EndStage::Over | EndStage::FilmFrozen
    )
}

pub(super) fn live_viewer(sim: &mandrake_tfl_sim::TflSim) -> crate::tfl_hud_selection::Viewer {
    crate::tfl_hud_selection::Viewer {
        player: sim.local_player() as i8,
        team: sim.local_team().ok().flatten().unwrap_or(-1),
    }
}

pub(super) struct HudGpu {
    pub(super) overlay: OverlayRenderer,
    pub(super) images: Vec<crate::hud::OverlayImageSlot>,
    pub(super) scaler: InterfaceScaler,
    pub(super) scaled_content: Vec<[i32; 4]>,
    pub(super) fps: crate::hud::FpsOverlay,
    pub(super) minimap: crate::minimap::MinimapImages,
    pub(super) minimap_revision: Option<u64>,
    pub(super) replay_hud_renderer: crate::replay_hud::ReplayHudRenderer,
    pub(super) dev_console_renderer: crate::dev_console::DevConsoleRenderer,
}

pub(super) fn sound_log_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("M2_TFL_SOUND_LOG").is_some())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn play_sounds(
    sound: &mut tfl_sound::TflLevelSound,
    map: &crate::tfl_map::TflMap,
    scene: Option<&mut TflScene>,
    replay: &mut Option<TflReplay>,
    observer: &ObserverController,
    stepped: u32,
    voices: Vec<mandrake_tfl_sim::SoundEvent>,
    hud: Option<&mut TflHud>,
) {
    let log = sound_log_enabled();
    if log {
        for v in &voices {
            if let mandrake_tfl_sim::SoundKind::MonsterVoice(kind) = v.kind {
                tracing::debug!(
                    "TFL voice: tick {}: kind {kind} {:?} by object {:?}",
                    v.tick,
                    v.sound,
                    v.object
                );
            }
        }
    }
    let mut events = voices;
    events.extend(
        replay
            .as_mut()
            .map(TflReplay::take_sound_events)
            .unwrap_or_default(),
    );
    let news = replay
        .as_mut()
        .and_then(TflReplay::sim_mut)
        .map(|sim| (sim.tick, crate::tfl_net::interface_news(sim)));
    let mut hud = hud;
    if let (Some((tick, news)), Some(hud)) = (news.as_ref(), hud.as_deref_mut()) {
        for sketch in &news.sketches {
            if hud.sketch(sketch.flags, &sketch.points) {
                events.push(crate::tfl_net::game_sound(
                    *tick,
                    crate::tfl_net::SKETCH_SOUND_SITE,
                    crate::tfl_net::SKETCH_SOUND,
                ));
            }
        }
    }
    let cells = (
        map.tfl_mesh.cell_width as i32,
        map.tfl_mesh.cell_height as i32,
    );
    let view = TflHudView::of_observer(observer.origin, observer.yaw, cells);
    let height = (observer.origin[1] * crate::tfl_objects::WORLD_PER_RENDER_UNIT) as i32;
    let listener = sound.listener([view.observer.0, view.observer.1, height], view.facing);
    let local = scene.map(TflScene::take_local_sounds).unwrap_or_default();
    sound.set_observer(replay.as_ref().is_some_and(TflReplay::observer));
    sound.tick_with_local(
        &events,
        &local,
        replay.as_ref().and_then(TflReplay::sim),
        &map.archive,
        &listener,
        stepped,
    );
    let captions = sound.take_captions();
    if let Some(hud) = hud {
        for text in &captions {
            hud.print(text);
        }
        for chat in news.iter().flat_map(|(_, n)| &n.chats) {
            hud.chat(chat.player, &chat.text);
        }
    }
    for p in sound.take_played() {
        if log {
            tracing::debug!(
                "TFL sound: tick {}: {} on channel {} at {:?}, listener {:?}, volume {:#x} attenuated {:#x} left {:#x} right {:#x}",
                p.tick,
                p.sound,
                p.channel,
                p.location.map(|w| (w.x, w.y)),
                (listener.location.x, listener.location.y, listener.facing),
                p.volumes.volume,
                p.volumes.attenuated,
                p.volumes.left,
                p.volumes.right
            );
        }
    }
}

#[allow(clippy::large_enum_variant)]
pub(super) enum LiveGame {
    Solo(tfl_live::TflLive),
    Net(Box<crate::tfl_net::TflNetWindow>),
}

impl LiveGame {
    pub(super) fn tick(&self) -> u32 {
        match self {
            Self::Solo(l) => l.tick(),
            Self::Net(n) => n.tick(),
        }
    }

    pub(super) fn stop(&self) -> Option<String> {
        match self {
            Self::Solo(l) => l.stop().map(ToString::to_string),
            Self::Net(n) => n.stop().map(str::to_string),
        }
    }

    pub(super) fn give(&mut self, command: mandrake_rec::CommandPacket) -> bool {
        match self {
            Self::Solo(l) => l.give(command),
            Self::Net(n) => crate::tfl_net::give(&mut n.play.net, &command),
        }
    }

    pub(super) fn solo(&self) -> Option<&tfl_live::TflLive> {
        match self {
            Self::Solo(l) => Some(l),
            Self::Net(_) => None,
        }
    }

    pub(super) fn solo_mut(&mut self) -> Option<&mut tfl_live::TflLive> {
        match self {
            Self::Solo(l) => Some(l),
            Self::Net(_) => None,
        }
    }

    pub(super) fn net(&self) -> Option<&crate::tfl_net::TflNetWindow> {
        match self {
            Self::Solo(_) => None,
            Self::Net(n) => Some(n),
        }
    }

    pub(super) fn net_mut(&mut self) -> Option<&mut crate::tfl_net::TflNetWindow> {
        match self {
            Self::Solo(_) => None,
            Self::Net(n) => Some(n),
        }
    }

    pub(super) fn is_net(&self) -> bool {
        matches!(self, Self::Net(_))
    }
}

pub(super) struct Live {
    pub(super) game: LiveGame,
    pub(super) selection: tfl_input::TflSelection,
    pub(super) sound: tfl_sound::TflLevelSound,
    pub(super) mouse: Mouse,
    pub(super) time: u64,
    pub(super) local_sprites: LocalSprites,
    pub(super) marker_collection: FourCC,
    pub(super) game_time: i32,
    pub(super) level: FourCC,
    pub(super) difficulty: i16,
}

impl Live {
    pub(super) fn start(
        view: &GameView,
        mut game: LiveGame,
        args: &Args,
        audio: Option<AudioLink>,
        (level, difficulty): (FourCC, i16),
    ) -> Self {
        let sources = view
            .replay
            .as_ref()
            .and_then(TflReplay::sim)
            .map(|s| s.sound_sources().to_vec())
            .unwrap_or_default();
        let mut sound = tfl_sound::TflLevelSound::open_with_config(
            &view.map,
            &sources,
            audio.filter(|_| !args.mute),
            crate::app::sound::sound_preference_flags(&args.archive),
            view.sound_rules,
            args.sound_3d_enabled(),
            args.reverb_mode(),
        );
        if let LiveGame::Solo(solo) = &mut game {
            sound.set_restored_ambient_volumes(&solo.take_restored_ambient_volumes());
        }
        if game.is_net() {
            sound.load_myth2_whisper(&args.archive);
        }
        println!("TFL game: sound: {}", sound.summary());
        let mut selection = tfl_input::TflSelection::with_rules(selection_rules(args));
        selection.strings = tfl_input::SelectionStrings::of_map(&view.map);
        selection.chat_allowed = game.is_net();
        let game_time = game.tick() as i32;
        Self {
            game,
            selection,
            sound,
            mouse: Mouse::default(),
            time: 0,
            local_sprites: LocalSprites::with_capacity(TFL_MAX_LOCAL_SPRITES),
            marker_collection: interface_collection(&view.map.archive),
            game_time,
            level,
            difficulty,
        }
    }
}

pub(super) const SKETCH_COMMAND: u8 = 12;

pub(crate) fn sketch_payload(flags: u16, points: &[u16]) -> Vec<u8> {
    let mut p = flags.to_be_bytes().to_vec();
    p.extend((points.len() as i16).to_be_bytes());
    for w in points {
        p.extend(w.to_be_bytes());
    }
    p
}

pub(super) fn net_news(
    net: &crate::tfl_net::TflNetWindow,
    frame: crate::tfl_net::WindowFrame,
    mut hud: Option<&mut TflHud>,
    sounds: &mut Vec<mandrake_tfl_sim::SoundEvent>,
) {
    let tick = net.tick();
    for (chat, shown) in frame.chats {
        let name = usize::try_from(chat.player)
            .ok()
            .and_then(|p| net.names.get(p))
            .cloned()
            .unwrap_or_default();
        println!(
            "TFL game: chat from player {} ({name}){} at tick {tick}: {}{}",
            chat.player,
            if chat.team_only { " to its team" } else { "" },
            String::from_utf8_lossy(&chat.text),
            if shown {
                format!(", sound {:#x}", crate::tfl_net::chat_sound(chat.team_only))
            } else {
                " (not shown: another team's)".into()
            }
        );
        if shown {
            if let Some(h) = hud.as_deref_mut() {
                h.chat(chat.player, &chat.text);
            }
            sounds.push(crate::tfl_net::game_sound(
                tick,
                crate::tfl_net::CHAT_SOUND_SITE,
                crate::tfl_net::chat_sound(chat.team_only),
            ));
        }
    }
    for (player, name) in frame.dropped {
        println!("TFL game: player {player} ({name}) left the game: dropped at tick {tick}");
        if let Some(h) = hud.as_deref_mut() {
            h.print(&net.left_line(&name));
        }
    }
}

pub(crate) fn drawn_world(
    replay: Option<&TflReplay>,
    fraction: i32,
) -> crate::world_view::WorldView {
    drawn_world_with_live(replay, fraction, None)
}

pub(super) fn drawn_world_with_live(
    replay: Option<&TflReplay>,
    fraction: i32,
    live: Option<&crate::world_view::tfl::ObjectHistory>,
) -> crate::world_view::WorldView {
    replay.map_or_else(Default::default, |r| {
        crate::world_view::tfl::pick_view(r, fraction, live)
    })
}

pub(crate) struct LiveGpu {
    pub(super) dialog_overlay: OverlayRenderer,
    pub(super) dialog: Option<OverlayImage>,
    pub(super) revision: u64,
    pub(super) scaler: InterfaceScaler,
}

pub(super) fn selection_rules(args: &Args) -> crate::selection_input::SelectionRules {
    let interface = crate::interface_config::load(args.conf.as_deref(), false);
    let choice = interface.with_selection(args.selection).selection;
    println!("TFL game: selection by {choice:?}'s rules");
    choice.tfl_rules()
}

pub(super) fn speed_mode(game_mode: i16) -> GameMode {
    match game_mode {
        0 => GameMode::Film,
        NETWORK_GAME_MODE => GameMode::Network,
        _ => GameMode::Solo,
    }
}

pub(crate) fn game_start_camera(map: &TflMap, args: &Args, replay: Option<&TflReplay>) -> Camera {
    let network_team = replay
        .and_then(TflReplay::sim)
        .filter(|s| s.game_mode == NETWORK_GAME_MODE)
        .and_then(|s| s.local_team().ok().flatten());
    match network_team {
        Some(team) => super::scene::network_start_camera(map, args, team),
        None => start_camera(map, args),
    }
}

impl GameView {
    pub(super) fn modal(&self) -> bool {
        self.quit
            .as_ref()
            .is_some_and(|q| q.modeless_rect().is_none())
    }

    pub(super) fn modeless_rect(&self) -> Option<[i32; 4]> {
        self.quit.as_ref().and_then(TflQuitDialog::modeless_rect)
    }

    #[cfg(all(test, feature = "slow-tests"))]
    pub(super) fn new(
        args: &Args,
        view: &ViewSettings,
        map: TflMap,
        replay: Option<TflReplay>,
    ) -> Self {
        Self::new_with_tags(args, view, map, replay, None)
    }

    pub(super) fn new_with_tags(
        args: &Args,
        view: &ViewSettings,
        mut map: TflMap,
        replay: Option<TflReplay>,
        tfl_tags: Option<std::sync::Arc<mandrake_tag::TagArchive>>,
    ) -> Self {
        let hud = tfl_tags
            .or_else(|| {
                crate::tfl_game::chosen_game(args).1.and_then(|dir| {
                    let plugin = args.tfl_plugin.as_deref().and_then(|name| {
                        mandrake_tag::tfl::find_tfl_external_plugin_by_name(&dir, name)
                    });
                    mandrake_tag::tag_files::open_tfl_tags_with_plugin(
                        &dir,
                        plugin.as_ref().map(|p| p.path.as_path()),
                    )
                    .ok()
                    .map(std::sync::Arc::new)
                })
            })
            .map(|archive| {
                let setup = match replay
                    .as_ref()
                    .and_then(TflReplay::sim)
                    .filter(|s| s.game_mode == NETWORK_GAME_MODE)
                {
                    Some(sim) => TflHudSetup::live_network(
                        &map,
                        sim.local_player(),
                        sim.local_team().ok().flatten(),
                    ),
                    None => TflHudSetup::of_map(&map),
                };
                let mut hud = TflHud::new(archive, setup);
                let interface = crate::interface_config::load(args.conf.as_deref(), false);
                hud.set_status_bar(interface.status_bar);
                hud.set_status_bar_shown(interface.status_bar_visible);
                hud.set_translucent_bars(view.translucent_bars);
                hud
            });
        let camera = game_start_camera(&map, args, replay.as_ref());
        let film_end = map.film.as_ref().map(|f| f.end_tick);
        let mut observer = ObserverController::from_camera(&camera);
        observer.constants = crate::start_camera::load_observer_physics_constants(&map.archive);
        let mode = replay
            .as_ref()
            .and_then(TflReplay::sim)
            .map_or(if map.film.is_some() { 0 } else { 2 }, |s| s.game_mode);
        let teams = crate::start_camera::StartTeams {
            mode,
            ..crate::start_camera::StartTeams::solo()
        };
        observer.min_zoom = crate::start_camera::start_min_zoom(&[], &teams, false);
        let mut camera_control = crate::camera_control::CameraControl::new_for_map(0, false);
        let mesh_data = map.tag(b"mesh", map.mesh.mesh_id);
        let speed = GameSpeed::for_map(
            speed_mode(mode),
            map.mesh.mesh_id,
            mesh_data.as_deref().unwrap_or_default(),
            args.game_speed,
        );
        match mesh_data {
            Some(data) => camera_control.set_mesh_edges(
                &data,
                (map.mesh.cell_width, map.mesh.cell_height),
                TFL_CELL_SIZE,
            ),
            None => info!("TFL: no mesh tag read; the camera has no edges"),
        }
        let look = super::scene::TflLook::new(args, &mut map, view, false);
        let telemetry_mode = match mode {
            0 => "film_replay",
            NETWORK_GAME_MODE => {
                if args.net_host.is_some() {
                    "multiplayer_host"
                } else {
                    "multiplayer_join"
                }
            }
            _ => "solo",
        };
        let difficulty = replay
            .as_ref()
            .and_then(TflReplay::sim)
            .map(|s| s.difficulty);
        crate::crash_report::enter_map(
            "tfl",
            telemetry_mode,
            &map.mesh_name,
            map.mesh.mesh_id.as_str(),
            difficulty,
            Some(f32::from(speed.speed()) / 256.0),
            false,
            &[],
        );
        let replay_theater = if mode == 0 {
            replay
                .as_ref()
                .and_then(TflReplay::sim)
                .map(|sim| super::replay_theater::new_tfl_replay_theater(&map, sim))
        } else {
            None
        };
        let mut view = Self {
            map,
            smooth: view.smoothing,
            sound_rules: view.sound_rules,
            hover_frames: view.hover_frames,
            hover: HoverTracker::default(),
            look: Some(look),
            settings_path: if cfg!(test) {
                args.conf.clone()
            } else {
                args.conf
                    .clone()
                    .or_else(crate::settings::user_settings_path)
            },
            snapshots: tfl_menu::TflSnapshots::default(),
            snapshot_copy: None,
            restoring: None,
            film_ui: None,
            film_mouse: Mouse::default(),
            film_time: 0,
            replay_theater,
            replay_tracker: super::replay_theater::TflReplayTracker::default(),
            camera_before: camera.current_state(),
            render_camera: camera.clone(),
            motion: MotionClock::default(),
            motion_tick: None,
            fraction: FRACTION_ONE,
            film_end,
            end: MapEnd::new(false),
            end_announced: false,
            camera,
            observer,
            replay,
            speed,
            volume_adjust: crate::audio_out::VolumeAdjuster::default(),
            paused: false,
            typed: tfl_input::TypedKeys::default(),
            presses: Vec::new(),
            obmo: ObmoCamera::default(),
            camera_control,
            scene: None,
            live: None,
            quit: None,
            quit_events: Vec::new(),
            net_pause: None,
            net_trade: None,
            modeless_press: false,
            quit_gpu: None,
            film_sound: None,
            hud,
            hud_gpu: None,
            world: 0,
        };
        view.reseed_tfl_alive_monsters();
        view
    }

    pub(super) fn current_night_brightness(&self) -> Option<i16> {
        if let Some(scene) = self.scene.as_ref() {
            scene.night_brightness()
        } else if let Some(look) = self.look.as_ref() {
            look.night_brightness()
        } else {
            None
        }
    }

    pub(super) fn apply_night_brightness(&mut self, pct: i16) -> bool {
        if let Some(scene) = self.scene.as_mut() {
            scene.set_night_brightness(pct)
        } else if let Some(look) = self.look.as_mut() {
            look.set_night_brightness(pct)
        } else {
            false
        }
    }

    pub(super) fn camera_frame(&self) -> mandrake_view::model_surfaces::WorldFrame {
        super::scene::world_frame((
            u32::from(self.map.mesh.cell_width),
            u32::from(self.map.mesh.cell_height),
        ))
    }

    pub(super) fn observer_state(&self) -> crate::camera_control::ObserverState {
        self.camera_control
            .observer(&self.observer, self.camera_frame())
    }

    pub(super) fn sniff_poll_with(&mut self, held: &mut Vec<u16>, key: i16) -> bool {
        let presses = std::mem::take(&mut self.presses);
        held.extend(presses.iter().filter_map(|(a, _)| a.engine_id()));
        held.sort_unstable();
        held.dedup();
        let action = mandrake_tfl_sim::sniffing::InputAction {
            key,
            ..mandrake_tfl_sim::sniffing::InputAction::with_actions(held)
        };
        let cleared = self
            .replay
            .as_mut()
            .is_some_and(|r| !r.sniff_action(&action));
        if cleared {
            if key != -1 || !presses.is_empty() {
                println!(
                    "TFL game: the sniffer cleared the poll (key {key}, presses {:?})",
                    presses
                        .iter()
                        .map(|(a, _)| a.config_name())
                        .collect::<Vec<_>>()
                );
            }
        } else {
            press_actions(self, presses);
        }
        cleared
    }

    pub(super) fn step_observer(
        &mut self,
        axes: mandrake_view::camera::myth_observer::ObserverAxes,
        shift: bool,
    ) {
        self.observer.zoom_locked = shift;
        self.camera_before = self.camera.current_state();
        crate::camera_control::step_free_observer(
            &self.camera_control,
            &mut self.observer,
            axes,
            None,
        );
    }

    pub(super) fn place_camera(&mut self) {
        place_camera_at(&self.map, &self.observer, &mut self.camera);
    }

    pub(super) fn begin_frame(&mut self, since_tick: Duration, now_ms: u32) {
        let alpha = camera_alpha(since_tick);
        self.render_camera = if self.smooth && alpha < 1.0 {
            self.camera.interpolate(&self.camera_before, alpha)
        } else {
            self.camera.clone()
        };
        self.fraction = match self.replay.as_ref() {
            Some(r) if self.smooth => {
                let speed = self
                    .speed
                    .speed()
                    .min(mandrake_sim::game_speed::NORMAL_SPEED);
                if self.motion_tick != Some(r.tick()) {
                    self.motion_tick = Some(r.tick());
                    let late = since_tick.as_millis().min(u128::from(now_ms)) as u32;
                    self.motion.fraction(r.tick(), now_ms - late, speed);
                }
                object_history::frame_fraction(self.motion.fraction(r.tick(), now_ms, speed))
            }
            _ => FRACTION_ONE,
        };
    }
}

impl TflApp {
    pub(super) fn tick(&mut self) {
        let _phase = crate::app::guard::enter_phase(crate::app::guard::HangPhase::TflTick);
        self.quit_frame();
        let now = Instant::now();
        let mut ticks = 0;
        let held = !matches!(self.load, LoadFlow::Idle);
        if let Some(game) = self.game.as_mut() {
            self.last_tick = catch_up_from(self.last_tick, now);
            let was_seeking = !held && game.is_replay_seeking();
            while !held && now.duration_since(self.last_tick) >= TICK {
                if game.live.is_some()
                    && let Some(sim) = game.replay.as_mut().and_then(TflReplay::sim_mut)
                {
                    let cells = (
                        game.map.tfl_mesh.cell_width as i32,
                        game.map.tfl_mesh.cell_height as i32,
                    );
                    game.obmo.consume(sim, &game.observer, cells);
                }
                let flags = ObmoCamera::flags(game.replay.as_ref(), game.live.is_some());
                let locked = crate::camera_control::user_camera_locked_by(flags);
                let edge = if locked || game.modal() || self.dev_console.is_open() {
                    Default::default()
                } else {
                    crate::controls::tfl::edge_scroll(
                        self.mouse.map(|(x, y)| (x as f32, y as f32)),
                        self.size,
                        &self.controls.options,
                        game.live
                            .as_ref()
                            .map_or(game.film_mouse.left, |l| l.mouse.left),
                    )
                };
                let edge_actions = crate::controls::tfl::edge_actions(&edge);
                let mut axes =
                    crate::controls::sum_axes(&[self.controls.keyboard_axes(&self.keys), edge]);
                let keys = &self.keys;
                let key = game.typed.poll(|k| keys.is_down(k));
                if key == 0x0c
                    && let Some(sim) = game.replay.as_mut().and_then(TflReplay::sim_mut)
                {
                    let on = sim.camera_control_flags & crate::camera_control::FLAG_TRACK == 0;
                    sim.camera_control_flags ^= crate::camera_control::FLAG_TRACK;
                    let list = game
                        .map
                        .tag(b"stli", mandrake_common::FourCC(*b"inct"))
                        .and_then(|d| {
                            mandrake_tag::tfl::TflStringList::from_tag(
                                mandrake_common::FourCC(*b"stli"),
                                1,
                                &d,
                            )
                            .ok()
                        })
                        .map(|l| l.strings)
                        .unwrap_or_default();
                    let get = |i: usize| list.get(i).cloned().unwrap_or_default();
                    let mut text = get(0);
                    text.push(b' ');
                    text.extend(get(if on { 1 } else { 2 }));
                    println!(
                        "TFL game: object tracking {} at tick {}: {:?}",
                        if on { "on" } else { "off" },
                        sim.tick,
                        String::from_utf8_lossy(&text)
                    );
                    if let Some(hud) = game.hud.as_mut() {
                        hud.print(&text);
                    }
                }
                let cleared = if !locked && !game.modal() {
                    self.held_actions.clear();
                    self.held_actions.extend(
                        ControlAction::ALL
                            .iter()
                            .filter(|&&a| {
                                a != ControlAction::OverheadMap
                                    && self.controls.is_held(a, &self.keys)
                            })
                            .chain(&edge_actions)
                            .filter_map(|a| a.engine_id()),
                    );
                    game.sniff_poll_with(&mut self.held_actions, key)
                } else {
                    let presses = std::mem::take(&mut game.presses);
                    press_actions(game, presses);
                    false
                };
                if cleared || locked {
                    axes = Default::default();
                }
                if locked {
                    let tick = game.replay.as_ref().map_or(0, TflReplay::tick);
                    let after = game
                        .obmo
                        .control(flags, &mut game.observer, &game.map, tick);
                    if after != flags
                        && let Some(sim) = game.replay.as_mut().and_then(TflReplay::sim_mut)
                    {
                        sim.camera_control_flags = after;
                    }
                    use crate::camera_control::{FLAG_MOVE, FLAG_TRACK};
                    if after & FLAG_TRACK != 0
                        && after & FLAG_MOVE == 0
                        && let Some(sim) = game.replay.as_ref().and_then(TflReplay::sim)
                    {
                        let speed = if game.paused {
                            0
                        } else {
                            i32::from(game.speed.speed())
                        };
                        game.obmo
                            .track_poll(sim, speed, &mut game.observer, &game.map, &mut axes);
                    }
                }
                let wheel = self.wheel.tick(self.controls.options.mouse_wheel);
                if !locked {
                    axes = crate::controls::sum_axes(&[axes, wheel]);
                }
                game.step_observer(axes, self.keys.modifiers().shift);
                if edge != Default::default() {
                    debug!(
                        "TFL edge scroll: forward {} left {} -> observer origin {:?} yaw {}",
                        edge.forward, edge.left, game.observer.origin, game.observer.yaw
                    );
                }
                game.place_camera();
                let before = game.replay.as_ref().filter(|_| game.smooth).map(|r| {
                    let history = game
                        .scene
                        .as_ref()
                        .and_then(|s| s.cached_live_history(r))
                        .cloned()
                        .unwrap_or_else(|| crate::world_view::tfl::history(r));
                    (r.tick(), history)
                });
                let ui = self.ui.unwrap_or_else(|| {
                    UiScale::new(
                        crate::ui_scale::UiScaleMode::Native,
                        self.size.0,
                        self.size.1,
                    )
                });
                let live_history = before.as_ref().map(|(_, h)| h);
                if let Some(live) = game.live.as_mut() {
                    live.mouse.attack_ground = self
                        .controls
                        .is_held(ControlAction::AttackGround, &self.keys);
                    live.mouse.recall_preset = self
                        .controls
                        .is_held(ControlAction::RecallSetPreset, &self.keys);
                    live.mouse.number = ControlAction::PRESET_SELECTIONS
                        .iter()
                        .position(|&a| self.controls.is_held(a, &self.keys));
                    Self::sync_common_mouse(&mut live.mouse, &self.controls, &self.keys);
                    let options = &self.controls.options;
                    live.selection.alternate_recall = options.alternate_preset_recall;
                    live.selection.machine.modern_mouse_controls = options.modern_mouse_controls;
                    live.selection.machine.left_drag_bands = options.left_click_doesnt_gesture;
                    live.selection.machine.alternate_unit_selection =
                        options.alternate_unit_selection;
                    live.selection.machine.right_click =
                        crate::app::input::right_click_mode(options.right_click);
                    Self::live_tick_with(game, self.size, ui, cleared, locked, live_history);
                    track(game);
                    if let Some(sim) = game.replay.as_mut().and_then(TflReplay::sim_mut) {
                        game.obmo.consume(
                            sim,
                            &game.observer,
                            (
                                game.map.tfl_mesh.cell_width as i32,
                                game.map.tfl_mesh.cell_height as i32,
                            ),
                        );
                    }
                } else if game.replay.is_some() {
                    Self::sync_common_mouse(&mut game.film_mouse, &self.controls, &self.keys);
                    Self::film_poll_with(
                        game,
                        self.size,
                        ui,
                        || selection_rules(&self.args),
                        cleared,
                        locked,
                        live_history,
                    );
                    let Some(r) = game.replay.as_mut() else {
                        continue;
                    };
                    if let Some(hud) = game.hud.as_ref() {
                        r.set_overhead_map_state(hud.map_state());
                    }
                    let mut stepped = 0;
                    if !was_seeking && !game.is_replay_seeking() {
                        let paused = game.paused || game.quit.is_some();
                        let steps = game.speed.advance(1, paused);
                        for _ in 0..steps {
                            let ok = game
                                .replay
                                .as_mut()
                                .is_some_and(|r| steps_on(Some(r), game.film_end) && r.step());
                            if !ok {
                                break;
                            }
                            game.record_tfl_kills();
                            game.maybe_capture_tfl_checkpoint();
                            stepped += 1;
                        }
                        track(game);
                    }
                    if let (Some(film), Some(sim)) = (
                        game.film_ui.as_mut(),
                        game.replay.as_ref().and_then(TflReplay::sim),
                    ) {
                        film.selection.forget_removed(sim);
                        if let Some(hud) = game.hud.as_mut() {
                            hud.update_selection(
                                sim,
                                &film.selection.selected,
                                crate::tfl_hud_selection::Viewer::FILM,
                            );
                        }
                    }
                    if !was_seeking && !game.is_replay_seeking() {
                        let Some(r) = game.replay.as_mut() else {
                            continue;
                        };
                        let sound = game.film_sound.get_or_insert_with(|| {
                            let sources = r
                                .sim()
                                .map(|s| s.sound_sources().to_vec())
                                .unwrap_or_default();
                            let link = self.audio.clone().filter(|_| !self.args.mute);
                            let flags =
                                crate::app::sound::sound_preference_flags(&self.args.archive);
                            let sound = tfl_sound::TflLevelSound::open_with_config(
                                &game.map,
                                &sources,
                                link,
                                flags,
                                game.sound_rules,
                                self.args.sound_3d_enabled(),
                                self.args.reverb_mode(),
                            );
                            println!("TFL film: sound: {}", sound.summary());
                            sound
                        });
                        play_sounds(
                            sound,
                            &game.map,
                            game.scene.as_mut(),
                            &mut game.replay,
                            &game.observer,
                            stepped,
                            Vec::new(),
                            game.hud.as_mut(),
                        );
                    }
                }
                if let (Some((tick, objects)), Some(r)) = (before, game.replay.as_mut())
                    && r.tick() != tick
                {
                    r.record_history(objects);
                }
                if let Some(hud) = game.hud.as_mut() {
                    let sim = match game.live.as_ref() {
                        Some(live) => game
                            .replay
                            .as_ref()
                            .and_then(TflReplay::sim)
                            .map(|s| (live.game.tick(), s)),
                        None => game
                            .replay
                            .as_ref()
                            .and_then(|r| r.sim().map(|s| (r.tick(), s))),
                    };
                    let view = sim.map_or_else(crate::world_view::WorldView::default, |(t, s)| {
                        crate::world_view::tfl::interface_view(s, t)
                    });
                    hud.update_owned(view);
                    if let Some((_, s)) = sim {
                        hud.update_scores(s);
                    }
                }
                self.last_tick += TICK;
                ticks += 1;
                game.world += 1;
            }
            if let Some(net) = game.live.as_mut().and_then(|l| l.game.net_mut()) {
                if ticks == 0 {
                    let frame = net.frame(&mut game.replay, 0);
                    let mut sounds = Vec::new();
                    net_news(net, frame, game.hud.as_mut(), &mut sounds);
                }
                if net.host_gone && self.menus.is_none() {
                    self.exit = true;
                }
            }
            let frame_now = if !held && game.is_replay_seeking() {
                game.step_replay_seek_budgeted();
                let after = Instant::now();
                self.last_tick = after;
                after
            } else {
                now
            };
            game.place_camera();
            game.begin_frame(
                frame_now.duration_since(self.last_tick),
                self.started.elapsed().as_millis() as u32,
            );
        }
    }

    pub(super) fn step_draw_state(&mut self) -> (f32, f32) {
        if self
            .game
            .as_ref()
            .is_some_and(|g| g.end.finished(self.load_clock()))
        {
            self.finish_game();
        }
        let had_game = self.game.is_some();
        self.step_load();
        self.tick();
        if had_game && self.game.is_none() && matches!(self.load, LoadFlow::Idle) {
            self.step_load();
        }
        let fade = self.load.alpha(self.load_clock());
        let end_fade = match self.game.as_mut() {
            Some(g) => {
                let stage = end_stage(g.replay.as_ref(), g.film_end);
                if stage != EndStage::Playing && !g.end_announced {
                    g.end_announced = true;
                    println!(
                        "TFL game: the end at tick {}: {stage:?}",
                        g.replay.as_ref().map_or(0, TflReplay::tick)
                    );
                }
                g.end.update(stage, self.started.elapsed().as_secs_f64());
                if self.menus.is_some() && report_follows(g) {
                    0.0
                } else {
                    g.end.alpha()
                }
            }
            None => 0.0,
        };
        (fade.max(end_fade), end_fade)
    }

    #[allow(unused_mut)]
    pub(super) fn draw(&mut self, mut frame: SceneFrame<'_>) {
        self.size = frame.size;
        self.ui = Some(frame.ui);
        #[cfg(not(target_arch = "wasm32"))]
        if self.step_sprite_cache_gen(&mut frame) {
            return;
        }
        if let Some(p) = self.parts.as_mut() {
            if self.game.is_none() {
                p.restart();
            }
            p.begin();
            if p.waits() {
                let _ = frame.device.poll(wgpu::PollType::wait_indefinitely());
            }
            p.lap(Part::GpuWait);
            if p.done() {
                let what = match self.game.as_ref() {
                    Some(g) if g.live.is_some() => "live game",
                    Some(g) if g.replay.is_some() => "film",
                    _ => "map",
                };
                p.print(frame.size, what);
                self.parts = None;
                self.exit = true;
            }
        }
        let (fade, end_fade) = self.step_draw_state();
        lap(&mut self.parts, Part::Tick);
        let size = frame.size;
        let gpu = Gpu {
            device: frame.device,
            queue: frame.queue,
            interface_format: frame.formats.interface,
            ui: frame.ui,
            ui_filter: frame.ui.filter(self.ui_filter).into(),
            menu_filter: self.menu_filter,
        };
        let encoder = frame.encoder;
        let interface = frame.interface;
        let mouse = self.mouse;
        let now_ms = self.started.elapsed().as_millis() as u32;
        let caps_lock = self.caps_lock();
        let restoring = self.game.as_ref().is_some_and(|g| g.restoring.is_some());
        self.snapshot_read(&gpu, size);
        let film_report = self
            .menus
            .as_ref()
            .is_some_and(|m| matches!(m.session.screen(), mandrake_session::Screen::FilmReport(_)));
        if !film_report || self.game.is_some() {
            self.report_backdrop = None;
        }
        let backdrop = self.report_backdrop.is_some();
        if backdrop {
            self.game = self.report_backdrop.take();
        }
        match (self.game.as_mut(), self.menus.as_mut()) {
            (_, Some(menus)) if restoring => {
                draw_menus(&gpu, menus, encoder, interface, size, self.cutscene_filter);
            }
            (Some(game), _) => {
                let scene_scale = mandrake_render::SceneScaleTarget::ensure(
                    &mut self.scene_scale,
                    gpu.device,
                    size,
                    self.view.resolution_scale,
                    frame.formats.scene,
                    gpu.interface_format,
                );
                let scene_size = scene_scale.map_or(size, mandrake_render::SceneScaleTarget::size);
                let depth = match scene_scale {
                    Some(scaled) => scaled.depth_view(),
                    None => {
                        if self.depth.as_ref().is_none_or(|(s, _)| *s != size) {
                            let view =
                                crate::render_passes::create_depth_view(gpu.device, size.0, size.1);
                            self.depth = Some((size, view));
                        }
                        let Some((_, depth)) = self.depth.as_ref() else {
                            return;
                        };
                        depth
                    }
                };
                let shared_water = self
                    .water_pipelines
                    .get_or_insert_with(|| {
                        mandrake_render::water::SharedWaterPipelines::new(gpu.device)
                    })
                    .clone();
                let scene = game.scene.get_or_insert_with(|| {
                    let _phase =
                        crate::app::guard::enter_phase(crate::app::guard::HangPhase::TflSceneNew);
                    let mut scene = TflScene::new(
                        gpu.device,
                        gpu.queue,
                        &RenderPipelineConfig {
                            width: size.0,
                            height: size.1,
                            target_format: frame.formats.scene,
                            depth_format: Some(wgpu::TextureFormat::Depth32Float),
                        },
                        gpu.interface_format,
                        &game.map,
                        game.replay.as_ref(),
                    );
                    scene.set_shared_water_pipelines(shared_water);
                    if let Some(look) = game.look.take() {
                        scene.set_look(look);
                    }
                    scene.enqueue_deferred_detail(gpu.device, &game.map);
                    scene.set_frame_per_prepare();
                    scene
                });
                let sim = game.replay.as_ref().and_then(TflReplay::sim);
                let selection = game
                    .live
                    .as_ref()
                    .map(|l| &l.selection)
                    .or_else(|| game.film_ui.as_ref().map(|f| &f.selection));
                let framed_monsters = selection
                    .map(tfl_input::TflSelection::framed_monsters)
                    .unwrap_or_default();
                let hovered = match sim {
                    Some(_) if game.hover_frames => {
                        let pointer = mouse.filter(|_| {
                            !self.dev_console.is_open()
                                && game
                                    .quit
                                    .as_ref()
                                    .is_none_or(|q| q.modeless_rect().is_some())
                        });
                        let (camera, fraction) = if game.smooth {
                            (&game.render_camera, game.fraction)
                        } else {
                            (&game.camera, FRACTION_ONE)
                        };
                        let replay = game.replay.as_ref();
                        let mesh = &game.map.mesh;
                        game.hover.update(now_ms, pointer.is_some(), || {
                            let world = replay.map_or_else(Default::default, |r| {
                                scene.cached_live_pick_view(r, fraction)
                            });
                            let view = tfl_input::View {
                                camera,
                                size,
                                mesh,
                                world: &world,
                                models: None,
                            };
                            let slot = tfl_input::monster_under(&view, pointer?)?;
                            Some(HoverPick {
                                id: slot as u32,
                                selected: framed_monsters.contains(&slot),
                                monster: true,
                            })
                        });
                        game.hover.hovered().map(|s| s as usize)
                    }
                    _ => None,
                };
                let ground_sprites = game
                    .live
                    .as_ref()
                    .map_or(&[][..], |l| l.local_sprites.drawn(l.game_time));
                let mut markers = tfl_markers_with(
                    selection,
                    sim,
                    &framed_monsters,
                    ground_sprites,
                    hovered,
                    caps_lock,
                );
                if let Some(band) = markers.band {
                    markers.band = Some(crate::render_passes::scale_pixel_rect(
                        band, size, scene_size,
                    ));
                }
                scene.set_markers(
                    game.hud.as_ref().and_then(TflHud::interface_colors),
                    markers,
                );
                scene.set_view_size(scene_size);
                scene.set_glide(game.smooth);
                {
                    let _phase =
                        crate::app::guard::enter_phase(crate::app::guard::HangPhase::TflPrepare);
                    if frame.flush_streaming
                        || (game.snapshots.wanted() && game.snapshot_copy.is_none())
                    {
                        scene.drain_streaming_sync(gpu.device, gpu.queue);
                    }
                    scene.prepare_changed(
                        gpu.device,
                        gpu.queue,
                        &game.map,
                        game.replay.as_ref(),
                        &game.render_camera,
                        game.world,
                        game.fraction,
                    );
                }
                if let Some(replay) = game.replay.as_mut() {
                    let (stains, marks, orders, starts) = scene.consumed();
                    replay.trim_consumed(stains, marks, orders, starts);
                }
                lap(&mut self.parts, Part::Prepare);
                let world_targets = match scene_scale {
                    Some(scaled) => WorldTargets {
                        color: scaled.color_view(),
                        interface: scaled.interface_view(),
                        depth: scaled.depth_view(),
                        color_texture: Some(scaled.color_texture()),
                    },
                    None => WorldTargets {
                        color: frame.color,
                        interface,
                        depth,
                        color_texture: Some(frame.color.texture()),
                    },
                };
                {
                    let _phase =
                        crate::app::guard::enter_phase(crate::app::guard::HangPhase::TflEncode);
                    scene.encode(
                        gpu.device,
                        gpu.queue,
                        encoder,
                        &world_targets,
                        scene_size,
                        &game.render_camera,
                    );
                    if let Some(scaled) = scene_scale {
                        scaled.blit(encoder, frame.color);
                    }
                }
                if game.snapshots.wanted() && game.snapshot_copy.is_none() {
                    game.snapshot_copy = Some(crate::screenshot::Readback::encode(
                        gpu.device,
                        encoder,
                        frame.color.texture(),
                    ));
                }
                lap(&mut self.parts, Part::Encode);
                let now_ms = self.started.elapsed().as_millis() as u32;
                let down = self.keys.is_down(crate::audio_out::VOLUME_DOWN_KEY);
                let up = self.keys.is_down(crate::audio_out::VOLUME_UP_KEY);
                let shift = self.keys.is_down(crate::controls::MythKey::SHIFT);
                let current = self
                    .audio
                    .as_ref()
                    .map_or(0.0, crate::audio_out::AudioLink::master_volume);
                if let Some(adj) = game.volume_adjust.update(down, up, shift, current, now_ms) {
                    let feedback = if let Some(audio) = self.audio.as_ref() {
                        audio.set_master_volume(adj.volume);
                        Some(adj)
                    } else {
                        None
                    };
                    if let Some(hud) = game.hud.as_mut() {
                        hud.show_volume_popup(feedback, game.speed.polls());
                    }
                }
                if let Some(hud) = game.hud.as_mut() {
                    hud.set_held_keys(&self.controls, &self.keys, self.caps_lock_key.is_down());
                    hud.update_speed_popup(game.speed.polls());
                }
                game.sync_replay_theater_for_render();
                draw_hud(
                    &gpu,
                    game,
                    encoder,
                    interface,
                    size,
                    now_ms,
                    &mut self.parts,
                    &self.dev_console,
                );
                draw_quit(&gpu, game, encoder, interface, size);
                lap(&mut self.parts, Part::Live);
            }
            (None, Some(menus)) => {
                draw_menus(&gpu, menus, encoder, interface, size, self.cutscene_filter);
            }
            (None, None) => {}
        }
        if backdrop {
            self.report_backdrop = self.game.take();
            if let (Some(game), Some(menus)) = (self.report_backdrop.as_mut(), self.menus.as_mut())
            {
                let report_gpu = game
                    .quit_gpu
                    .get_or_insert_with(|| LiveGpu::new(gpu.device, gpu.interface_format));
                report_gpu.draw_report(
                    (gpu.device, gpu.queue),
                    &mut menus.dialogs,
                    encoder,
                    (interface, size),
                    (gpu.menu_filter, gpu.ui),
                );
            }
        }
        if fade > 0.0 {
            self.fade
                .get_or_insert_with(|| {
                    mandrake_render::ScreenFade::new(gpu.device, gpu.interface_format)
                })
                .encode(encoder, interface, fade);
        }
        let now = self.load_clock();
        self.load.frame_drawn(now);
        if let Some(g) = self.game.as_mut() {
            g.end.frame_presented(end_fade);
        }
        let movie = self.menus.as_ref().is_some_and(|m| m.movie.is_some());
        if let (Some(cursor), Some(at), false, false) = (
            self.cursor.as_mut(),
            self.mouse,
            movie,
            self.dev_console.is_open(),
        ) {
            cursor.draw(
                gpu.device,
                gpu.queue,
                gpu.interface_format,
                encoder,
                interface,
                &gpu.ui,
                at,
                gpu.ui_filter,
            );
        }
        lap(&mut self.parts, Part::Cursor);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_hud(
    gpu: &Gpu<'_>,
    game: &mut GameView,
    encoder: &mut wgpu::CommandEncoder,
    target: &wgpu::TextureView,
    size: (u32, u32),
    now_ms: u32,
    parts: &mut Option<tfl_frame_parts::FrameParts>,
    dev_console: &crate::dev_console::DevConsole,
) {
    let paused = game.paused;
    let trading = game.modeless_rect();
    let now = match game.live.as_ref() {
        Some(live) => u64::from(live.game.tick()),
        None => game.replay.as_ref().map_or(0, |r| u64::from(r.tick())),
    };
    let map_id = game.map.mesh.mesh_id.as_str();
    let Some(hud) = game.hud.as_mut() else {
        return;
    };
    hud.set_paused(paused);
    hud.set_trading(trading.map(|r| untr_drop(r, gpu.ui)));
    let ui = gpu.ui;
    let logical = (ui.logical.0 as i32, ui.logical.1 as i32);
    hud.fps.frame_presented(now_ms);
    let HudGpu {
        overlay,
        images,
        scaler,
        scaled_content,
        fps,
        minimap,
        minimap_revision,
        replay_hud_renderer,
        dev_console_renderer,
    } = game.hud_gpu.get_or_insert_with(|| HudGpu {
        overlay: OverlayRenderer::new(gpu.device, gpu.interface_format),
        images: Vec::new(),
        scaler: InterfaceScaler::new(gpu.device, gpu.interface_format),
        scaled_content: Vec::new(),
        fps: crate::hud::FpsOverlay::default(),
        minimap: Default::default(),
        minimap_revision: None,
        replay_hud_renderer: crate::replay_hud::ReplayHudRenderer::new(),
        dev_console_renderer: crate::dev_console::DevConsoleRenderer::new(),
    });
    let fps_frame = hud.view_frame(logical);
    let mut fps_buf = [0u8; 32];
    let fps_text = hud.fps.write_text(&mut fps_buf);
    fps.update(
        overlay,
        gpu.device,
        gpu.queue,
        fps_text,
        fps_frame,
        |text| hud.fps_image(logical, text),
    );
    let map_draws = if let Some(scene) = game.scene.as_mut() {
        let ground_version = scene.ground_version();
        let camera = &game.render_camera;
        hud.map_frame_cached(logical, size, camera, ground_version, || {
            scene.view_outline_cached(camera, size)
        })
        .map(|(frame, map, revision)| {
            if *minimap_revision != Some(revision) {
                minimap.update(overlay, gpu.device, gpu.queue, map);
                *minimap_revision = Some(revision);
            }
            minimap.draws(frame)
        })
        .unwrap_or_default()
    } else {
        Vec::new()
    };
    let replay_theater = game
        .live
        .is_none()
        .then(|| game.replay_theater.as_ref().filter(|t| t.state.visible))
        .flatten();
    let replay_prompt_tags = (replay_theater.is_some() || dev_console.is_open())
        .then(|| hud.prompt_tags())
        .flatten();
    let top_bar_height = if dev_console.is_open() {
        hud.bar_rect(logical).map_or(0, |r| r.bottom.max(0))
    } else {
        0
    };
    let layers = hud.layers(logical, now);
    lap(parts, Part::HudLayers);
    images.resize_with(layers.len().max(images.len()), Default::default);
    for (slot, l) in images.iter_mut().zip(&layers) {
        slot.sync(
            overlay,
            gpu.device,
            gpu.queue,
            l.revision,
            (l.image.width as u32, l.image.height as u32),
            || l.rgba(),
        );
    }
    let map_box = map_draws.iter().map(|d| d.dst).reduce(|a, b| {
        let (x0, y0) = (a[0].min(b[0]), a[1].min(b[1]));
        let (x1, y1) = (
            (a[0] + a[2]).max(b[0] + b[2]),
            (a[1] + a[3]).max(b[1] + b[3]),
        );
        [x0, y0, x1 - x0, y1 - y0]
    });
    let map_count = map_draws.len();
    if let Some(theater) = replay_theater {
        let (font, locale) = replay_prompt_tags
            .as_ref()
            .map_or((None, None), |t| (Some(&t.family), Some(&t.locale)));
        replay_hud_renderer.update(
            overlay,
            gpu.device,
            gpu.queue,
            logical.0,
            logical.1,
            &theater.state,
            &theater.stats,
            &theater.kill_feed,
            font,
            locale,
        );
    }
    if dev_console.is_open() {
        let (font, locale) = replay_prompt_tags
            .as_ref()
            .map_or((None, None), |t| (Some(&t.family), Some(&t.locale)));
        dev_console_renderer.update(
            overlay,
            gpu.device,
            gpu.queue,
            logical.0,
            logical.1,
            top_bar_height,
            dev_console,
            crate::dev_console::ConsoleStatus::new("TFL", map_id),
            font,
            locale,
        );
    }
    let replay_draws = replay_theater
        .map(|theater| {
            replay_hud_renderer.draws(logical.0, logical.1, &theater.state, &theater.stats)
        })
        .unwrap_or_default();
    let console_draws = dev_console_renderer.draws(
        dev_console,
        crate::dev_console::DevConsole::cursor_blink_visible(u64::from(now_ms)),
    );
    let draws: Vec<_> = map_draws
        .into_iter()
        .chain(images.iter().zip(&layers).filter_map(|(slot, l)| {
            let image = slot.image()?;
            Some(OverlayDraw::at(l.layer, image, l.x, l.y, l.alpha))
        }))
        .chain(fps.draw())
        .chain(replay_draws)
        .chain(console_draws)
        .collect();
    if !ui.is_scaled() {
        overlay.encode(gpu.device, gpu.queue, encoder, target, size, &draws);
    } else if scaler.cached_layer_content(ui.logical, &draws).is_some() {
        scaler.composite_content(
            gpu.queue,
            encoder,
            target,
            size,
            gpu.ui_filter,
            scaled_content,
        );
    } else {
        let layer = scaler.layer_view(gpu.device, ui.logical);
        overlay.encode_cleared(gpu.device, gpu.queue, encoder, layer, ui.logical, &draws);
        scaler.set_layer_cache(&draws);
        scaled_content.clear();
        if let Some(b) = map_box {
            scaled_content.push(b);
        }
        scaled_content.extend(draws[map_count..].iter().map(|d| d.dst));
        scaler.composite_content(
            gpu.queue,
            encoder,
            target,
            size,
            gpu.ui_filter,
            scaled_content,
        );
    }
    lap(parts, Part::HudUpload);
}

pub(super) fn lap(parts: &mut Option<tfl_frame_parts::FrameParts>, part: Part) {
    if let Some(p) = parts.as_mut() {
        p.lap(part);
    }
}

impl TflApp {
    fn wire_net_waker(&mut self, host: &ShellHost) {
        if let Some(waker) = host.net_waker()
            && let Some(menus) = self.menus.as_mut()
        {
            menus.ensure_waker(waker);
        }
    }
}

impl GameScene for TflApp {
    fn opening_title(&self) -> Option<String> {
        Some(self.title())
    }

    fn finish(&mut self) {
        self.end_live_game();
    }

    fn hides_system_cursor(&self) -> bool {
        !self.system_arrow && !self.dev_console.is_open()
    }

    fn dev_console_open(&self) -> bool {
        self.game.is_some() && self.dev_console.is_open()
    }

    fn on_window(&mut self, host: &ShellHost, window: &std::sync::Arc<winit::window::Window>) {
        self.window = Some(std::sync::Arc::clone(window));
        if self.hides_system_cursor() {
            window.set_cursor_visible(false);
        }
        self.wire_net_waker(host);
    }

    fn on_gpu(&mut self, host: &ShellHost, _late: bool) {
        self.wire_net_waker(host);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(overlay) = self.sprite_gen.as_mut() {
            overlay.is_integrated_or_cpu = matches!(
                host.gpu_device_type(),
                Some(wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::Cpu)
            );
        }
    }

    fn on_event(
        &mut self,
        host: &mut ShellHost,
        event_loop: &winit::event_loop::ActiveEventLoop,
        event: WindowEvent,
    ) {
        host.scene_event(self, event_loop, event);
    }

    fn on_wait(&mut self, host: &mut ShellHost, event_loop: &winit::event_loop::ActiveEventLoop) {
        self.wire_net_waker(host);
        host.scene_wait(self, event_loop);
        let net = self
            .game
            .as_ref()
            .and_then(|g| g.live.as_ref())
            .is_some_and(|l| l.game.is_net());
        let meta_active = self
            .menus
            .as_ref()
            .is_some_and(|m| m.metaserver.is_active());
        if (net || meta_active) && host.hidden() {
            if net {
                self.tick();
            } else if let Some(menus) = self.menus.as_mut()
                && let Some(launch) = menus.metaserver_step(None)
            {
                menus.pending = menus.pending.take().or(Some(launch));
            }
            event_loop.set_control_flow(winit::event_loop::ControlFlow::WaitUntil(
                crate::clock::Instant::now() + TICK / 4,
            ));
        }
    }

    fn on_wake(&mut self, host: &mut ShellHost) {
        self.wire_net_waker(host);
        if self.game.is_none()
            && let Some(menus) = self.menus.as_mut()
            && let Some(launch) = menus.metaserver_step(None)
        {
            menus.pending = menus.pending.take().or(Some(launch));
        }
    }

    fn game_tick(&self) -> Option<u32> {
        self.game.as_ref().and_then(|g| {
            g.replay
                .as_ref()
                .map(TflReplay::tick)
                .or_else(|| g.live.as_ref().map(|l| l.game.tick()))
        })
    }
}

impl TflApp {
    pub(super) fn confined_cursor_on_leave(&self, is_fullscreen: bool) -> Option<(f64, f64)> {
        #[cfg(not(target_arch = "wasm32"))]
        if self.sprite_gen.is_some() {
            return None;
        }
        if !is_fullscreen
            || !self.controls.options.confine_cursor
            || !self.focused
            || self.dev_console.is_open()
            || !self.game.as_ref().is_some_and(|g| !g.modal())
        {
            return None;
        }
        let (mx, my) = self.mouse?;
        crate::app::input::confined_cursor_target((mx as f32, my as f32), self.size)
    }

    fn keep_cursor_in_window(&mut self) -> bool {
        let Some(window) = self.window.clone() else {
            return false;
        };
        let is_fullscreen = crate::app::shell::is_window_fullscreen(&window);
        let Some((x, y)) = self.confined_cursor_on_leave(is_fullscreen) else {
            return false;
        };
        if window
            .set_cursor_position(winit::dpi::PhysicalPosition::new(x, y))
            .is_err()
        {
            return false;
        }
        self.mouse = Some((x.floor() as i32, y.floor() as i32));
        true
    }
}

impl FrameScene for TflApp {
    fn title(&self) -> String {
        self.window_title()
    }

    fn window_event(&mut self, event: &WindowEvent, size: (u32, u32)) {
        self.size = size;
        if let (WindowEvent::Focused(focused), Some(live)) = (
            event,
            self.game
                .as_ref()
                .and_then(|g| g.live.as_ref())
                .filter(|l| l.game.is_net()),
        ) {
            info!(
                "net: the window {} the focus at tick {}",
                if *focused { "has" } else { "lost" },
                live.game.tick()
            );
        }
        let console_open = self.game.is_some() && self.dev_console.is_open();
        let mut replay_hud_moved_consumed = false;
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse = Some((position.x.floor() as i32, position.y.floor() as i32));
                if !console_open {
                    if self.replay_hud_moved() {
                        replay_hud_moved_consumed = true;
                    } else {
                        self.bar_moved();
                    }
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if self.keep_cursor_in_window() {
                    return;
                }
                self.mouse = None;
                if let Some(theater) = self.game.as_mut().and_then(|g| g.replay_theater.as_mut()) {
                    theater.state.hovered_tick = None;
                    theater.state.cursor_pos = None;
                }
            }
            WindowEvent::Focused(true) => {
                self.focused = true;
            }
            WindowEvent::Focused(false) => {
                self.focused = false;
                self.mouse = None;
            }
            _ => {}
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.sprite_gen.is_some() {
            self.sprite_cache_event(event);
            return;
        }
        if self.game.is_none() {
            self.menu_event(event);
        }
        if let WindowEvent::ModifiersChanged(modifiers) = event {
            self.winit_modifiers = modifiers.state();
        }
        if console_open
            && matches!(
                event,
                WindowEvent::MouseInput { .. } | WindowEvent::CursorMoved { .. }
            )
        {
            if let WindowEvent::MouseInput {
                state: ElementState::Released,
                ..
            } = event
            {
                self.clear_console_mouse_buttons();
            }
            return;
        }
        match event {
            WindowEvent::KeyboardInput { event, .. } if self.game.is_some() => {
                if self.handle_dev_console_key(event) {
                    return;
                }
                let mapped = crate::app::input::myth_key_for_event(
                    event,
                    self.controls.options.system_keyboard_layout,
                );
                if let Some(key) = mapped.filter(|&k| {
                    k == crate::audio_out::VOLUME_DOWN_KEY || k == crate::audio_out::VOLUME_UP_KEY
                }) {
                    match event.state {
                        ElementState::Pressed => {
                            self.keys.press(key);
                            if !event.repeat {
                                self.poll_volume_adjustment();
                            }
                        }
                        ElementState::Released => {
                            self.keys.release(key);
                            self.poll_volume_adjustment();
                        }
                    }
                    return;
                }
                let key_in = KeyIn {
                    pressed: event.state == ElementState::Pressed,
                    repeat: event.repeat,
                    text: event.text.as_deref(),
                };
                if let PhysicalKey::Code(code) = event.physical_key {
                    if self.live_key_with(code, mapped, key_in) {
                        return;
                    }
                    if self.text_key(mapped, event) {
                        return;
                    }
                    if code == KeyCode::F9 && event.state == ElementState::Pressed && !event.repeat
                    {
                        let on = crate::sprite_interp::toggle();
                        println!("TFL: sprite in-betweens {}", if on { "on" } else { "off" });
                        if let Some(game) = self.game.as_mut() {
                            game.world += 1;
                        }
                        return;
                    }
                    if code == KeyCode::Escape && event.state == ElementState::Pressed {
                        if self.menus.is_some() {
                            self.leave_game();
                        } else {
                            self.exit = true;
                        }
                        return;
                    }
                } else if self.text_key(mapped, event) {
                    return;
                }
                if let Some(key) = mapped {
                    match event.state {
                        ElementState::Pressed if !event.repeat => {
                            if key.0 == mandrake_view::selection::state::CAPS_LOCK_KEY as u8 {
                                self.caps_lock_key.press();
                            }
                            self.keys.press(key);
                            self.press(key);
                        }
                        ElementState::Pressed => {
                            self.keys.press(key);
                            let actions = self.controls.actions_for_press(key, &self.keys);
                            if self.game.as_ref().is_some_and(|g| g.live.is_some()) {
                                self.double_tap_event(key, &actions, true);
                            }
                            let mut delta = 0i16;
                            for action in actions {
                                match action {
                                    ControlAction::DarkenLighting => {
                                        delta -= crate::lighting::NIGHT_BRIGHTNESS_STEP;
                                    }
                                    ControlAction::BrightenLighting => {
                                        delta += crate::lighting::NIGHT_BRIGHTNESS_STEP;
                                    }
                                    _ => {}
                                }
                            }
                            if delta != 0 {
                                self.adjust_night_brightness(delta);
                            }
                        }
                        ElementState::Released => self.keys.release(key),
                    }
                }
            }
            WindowEvent::Focused(false) => {
                self.keys = HeldKeys::default();
                self.wheel.clear();
                self.wheel_notches.clear();
                if let Some(game) = self.game.as_mut() {
                    game.observer.stop();
                    game.volume_adjust.reset();
                    if let Some(theater) = game.replay_theater.as_mut() {
                        theater.state.on_pointer_up();
                    }
                }
            }
            WindowEvent::CursorMoved { .. } if replay_hud_moved_consumed => {}
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } if self.replay_hud_click() => {}
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } if self.replay_hud_release() => {}
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } if self.replay_hud_contains_cursor() => {}
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } if self.bar_click() => {}
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } if self.bar_release() => {}
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } if !self.controls.options.right_click_through_ui
                && self.right_click_blocked_by_ui() => {}
            WindowEvent::CursorMoved { .. }
            | WindowEvent::MouseInput { .. }
            | WindowEvent::ModifiersChanged(_)
                if self.game.as_ref().is_some_and(|g| {
                    g.live.is_some() || g.quit.is_some() || g.replay.is_some()
                }) =>
            {
                self.live_mouse(event);
            }
            WindowEvent::MouseWheel { delta, .. } if self.game.is_some() => {
                if self.dev_console.is_open() {
                    let notches = self.wheel_notches.push(*delta);
                    if notches != 0 {
                        self.dev_console.handle_mouse_wheel(notches);
                    }
                    return;
                }
                let notches = self.wheel_notches.push(*delta);
                if notches != 0 {
                    let up = if notches > 0 { 1.0 } else { -1.0 };
                    for _ in 0..notches.unsigned_abs() {
                        self.wheel_notch(up);
                    }
                }
            }
            _ => {}
        }
    }

    fn frame(&mut self, frame: SceneFrame<'_>) {
        self.frame_timing.record(Instant::now());
        #[cfg(target_arch = "wasm32")]
        {
            static FRAMES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if n.is_power_of_two() || n.is_multiple_of(1800) {
                info!(
                    "web: TFL frame {n}, menus {}, game {}",
                    self.menus.is_some(),
                    self.game.is_some()
                );
            }
        }
        self.draw(frame);
    }

    fn wants_exit(&self) -> bool {
        self.exit
    }

    fn submitted(&mut self, submit_ms: f32, present_ms: f32) {
        if let Some(p) = self.parts.as_mut() {
            p.add(Part::Submit, submit_ms);
            p.add(Part::Present, present_ms);
        }
    }

    fn shot_info(&self, size: (u32, u32)) -> crate::screenshot::ShotInfo {
        let game = self.game.as_ref();
        let tick = game.map_or(0, |g| match g.live.as_ref() {
            Some(live) => live.game.tick(),
            None => g.replay.as_ref().map_or(0, TflReplay::tick),
        });
        let observer = game.map(GameView::observer_state);
        let camera = game.map(|g| {
            if g.smooth {
                &g.render_camera
            } else {
                &g.camera
            }
        });
        let hud = game.and_then(|g| g.hud.as_ref());
        let ui_scale = self.ui.and_then(crate::screenshot::ShotInfo::ui_scale_name);
        crate::screenshot::ShotInfo {
            film: self.args.replay.clone(),
            mesh: game.map_or_else(|| "tfl-menus".to_owned(), |g| g.map.mesh_name.clone()),
            mesh_id: game.map_or_else(String::new, |g| g.map.mesh.mesh_id.to_string()),
            difficulty: game
                .and_then(|g| g.replay.as_ref())
                .and_then(TflReplay::sim)
                .map(|s| s.difficulty),
            tick,
            subtitle: hud.and_then(|h| crate::screenshot::newest_subtitle(h.console_log())),
            size,
            observer: observer.map_or([0.0; 6], |o| [o.x, o.y, o.z, o.facing, o.pitch, o.zoom]),
            view_camera: camera.map_or([0.0; 6], |c| {
                [
                    c.target[0],
                    c.target[1],
                    c.target[2],
                    c.distance,
                    c.yaw,
                    c.pitch,
                ]
            }),
            game_speed: game.map_or(256, |g| g.speed.speed()),
            paused: game.is_some_and(|g| g.paused),
            selection: game
                .and_then(|g| g.live.as_ref())
                .map_or_else(Vec::new, |l| {
                    l.selection.selected.iter().map(|&s| s as u32).collect()
                }),
            fraction: game.map_or(0, |g| g.fraction),
            sampling: crate::screenshot::ShotInfo::sampling_name(self.view.sampling),
            fog: if self.view.extras.fog {
                crate::args::Fog::On
            } else {
                crate::args::Fog::Off
            },
            fog_seconds: 0.0,
            reflection_soft_edge: self.view.reflection_soft_edge,
            hover: game
                .filter(|g| g.hover.hovered().is_some())
                .and(self.mouse)
                .map(|(x, y)| (x as f32, y as f32)),
            caps_lock: self.caps_lock().is_some(),
            overhead_map: hud.is_some_and(TflHud::map_shown),
            ui_scale,
            argv: std::env::args().collect(),
            cwd: std::env::current_dir().ok(),
        }
    }

    fn print_line(&mut self, line: &str) {
        if let Some(hud) = self.game.as_mut().and_then(|g| g.hud.as_mut()) {
            hud.print(line.as_bytes());
        }
    }

    fn flush_last_recording(&mut self) -> Option<std::path::PathBuf> {
        let live = self.game.as_mut()?.live.as_mut()?;
        match &mut live.game {
            LiveGame::Solo(solo) => solo.write_film().and_then(Result::ok),
            LiveGame::Net(_) => None,
        }
    }

    fn current_camera(&self) -> Option<[f32; 6]> {
        let g = self.game.as_ref()?;
        let c = if g.smooth {
            &g.render_camera
        } else {
            &g.camera
        };
        Some([
            c.target[0],
            c.target[1],
            c.target[2],
            c.distance,
            c.yaw,
            c.pitch,
        ])
    }

    fn take_fps_cap_override(&mut self) -> Option<crate::app::fps_cap::FpsCap> {
        self.fps_cap_override.take()
    }

    fn take_ui_zoom_override(&mut self) -> Option<u16> {
        self.ui_zoom_override.take()
    }
}

pub(super) const fn shows_system_cursor(drawn: bool) -> bool {
    !drawn
}

pub(crate) fn tfl_markers(
    selection: Option<&tfl_input::TflSelection>,
    sim: Option<&mandrake_tfl_sim::TflSim>,
    ground: &[LocalSprite],
    hovered: Option<usize>,
    caps_lock: Option<mandrake_view::selection::state::CapsLock>,
) -> TflMarkers {
    let monsters = selection
        .map(tfl_input::TflSelection::framed_monsters)
        .unwrap_or_default();
    tfl_markers_with(selection, sim, &monsters, ground, hovered, caps_lock)
}

pub(super) fn tfl_markers_with(
    selection: Option<&tfl_input::TflSelection>,
    sim: Option<&mandrake_tfl_sim::TflSim>,
    monsters: &[usize],
    ground: &[LocalSprite],
    hovered: Option<usize>,
    caps_lock: Option<mandrake_view::selection::state::CapsLock>,
) -> TflMarkers {
    let mut framed = Vec::new();
    if let Some(sim) = sim {
        for &slot in monsters {
            if let Some(m) = sim.monsters.get(slot) {
                framed.push(TflFrame {
                    object: m.object,
                    monster: true,
                    hovered_only: false,
                    frame: true,
                });
            }
        }
        if let Some(object) = selection.and_then(tfl_input::TflSelection::framed_object)
            && sim.objects.get(object).is_some_and(|o| o.identifier != 0)
        {
            framed.push(TflFrame {
                object,
                monster: false,
                hovered_only: false,
                frame: true,
            });
        }
        if let Some(slot) = hovered.filter(|s| !monsters.contains(s) && tfl_input::live(sim, *s))
            && let Some(m) = sim.monsters.get(slot)
        {
            framed.push(TflFrame {
                object: m.object,
                monster: true,
                hovered_only: true,
                frame: true,
            });
        }
        if let Some(mode) = caps_lock {
            let hovered = hovered.filter(|s| tfl_input::live(sim, *s));
            let mut is_framed = vec![false; sim.monsters.len()];
            for &slot in monsters {
                if let Some(flag) = is_framed.get_mut(slot) {
                    *flag = true;
                }
            }
            for (slot, &already_framed) in is_framed.iter().enumerate() {
                if already_framed || hovered == Some(slot) || !tfl_input::live(sim, slot) {
                    continue;
                }
                if let Some(frame) = caps_lock_frame(sim, slot, mode) {
                    framed.push(frame);
                }
            }
        }
    }
    TflMarkers {
        framed,
        band: selection.and_then(|s| s.band),
        gesture: selection.and_then(|s| s.gesture.clone()),
        ground: ground.to_vec(),
    }
}

pub(crate) fn caps_lock_frame(
    sim: &mandrake_tfl_sim::TflSim,
    slot: usize,
    mode: mandrake_view::selection::state::CapsLock,
) -> Option<TflFrame> {
    use mandrake_view::selection::state as st;
    let m = sim.monsters.get(slot)?;
    let local_team = sim.local_team().ok().flatten().unwrap_or(-1);
    let context = st::GameContext {
        game_mode: u16::from(sim.game_mode == 1),
        ..st::GameContext::single_player(local_team, crate::tfl_live::LOCAL_PLAYER as i8)
    };
    let alliances = st::Alliances::new(16);
    let monster = st::MonsterInterface {
        team: m.team as i8,
        player: m.player,
        flags: 0,
        flags8: 0,
        definition_flags: 0,
        definition_class: 0,
    };
    let state = st::overlay_state(
        &context,
        &alliances,
        st::OverlayObject {
            flags: 0,
            monster: Some(&monster),
        },
        Some(mode),
    )?;
    Some(TflFrame {
        object: m.object,
        monster: true,
        hovered_only: true,
        frame: state.frame,
    })
}

pub(super) fn untr_drop(rect: [i32; 4], ui: UiScale) -> i32 {
    let fit = untr_fit(ui);
    let bottom = f64::from(fit.origin.1) + f64::from(rect[1] + rect[3]) * fit.factor;
    (bottom * f64::from(ui.logical.1) / f64::from(ui.window.1.max(1)))
        .ceil()
        .max(0.0) as i32
}

pub(crate) fn quit_fit(quit: Option<&TflQuitDialog>, ui: UiScale) -> CanvasFit {
    if quit.is_some_and(|q| q.modeless_rect().is_some()) {
        untr_fit(ui)
    } else {
        quit_dialog_fit(ui)
    }
}

pub(crate) fn untr_fit(ui: UiScale) -> CanvasFit {
    let mut fit = quit_dialog_fit(ui);
    fit.origin.1 = 0;
    fit
}

pub(crate) fn quit_dialog_fit(ui: UiScale) -> CanvasFit {
    crate::ui_scale::dialog_fit(ui, CANVAS)
}

impl LiveGpu {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self {
            dialog_overlay: OverlayRenderer::new(device, format),
            dialog: None,
            revision: u64::MAX,
            scaler: InterfaceScaler::new(device, format),
        }
    }

    pub(crate) fn draw_quit(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        quit: &TflQuitDialog,
        encoder: &mut wgpu::CommandEncoder,
        (target, size): (&wgpu::TextureView, (u32, u32)),
        (filter, ui): (InterfaceFilter, UiScale),
    ) {
        let Self {
            dialog_overlay,
            dialog,
            revision,
            scaler,
        } = self;
        if *revision != quit.revision() {
            let rgba = quit.canvas().to_rgba();
            match dialog.as_ref() {
                Some(i) => OverlayRenderer::update_image(queue, i, &rgba),
                None => {
                    *dialog =
                        Some(dialog_overlay.create_image(device, queue, CANVAS.0, CANVAS.1, &rgba));
                }
            }
            *revision = quit.revision();
        }
        if let Some(i) = dialog.as_ref() {
            let b = quit.bounds();
            let mut draw = OverlayDraw::at(OverlayLayer::Dialog, i, b.left, b.top, 0xff);
            draw.src = [b.left, b.top, b.right - b.left, b.bottom - b.top];
            draw.dst = draw.src;
            let layer = scaler.layer_view(device, CANVAS);
            dialog_overlay.encode_cleared(device, queue, encoder, layer, CANVAS, &[draw]);
            let fit = quit_fit(Some(quit), ui);
            scaler.composite_into(
                queue,
                encoder,
                target,
                Some([fit.origin.0, fit.origin.1, fit.size.0, fit.size.1]),
                size,
                filter,
            );
        }
    }

    pub(crate) fn draw_report(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        dialogs: &mut TflDialogs,
        encoder: &mut wgpu::CommandEncoder,
        (target, size): (&wgpu::TextureView, (u32, u32)),
        (filter, ui): (InterfaceFilter, UiScale),
    ) {
        let Some(b) = dialogs.stack().iter().map(|d| d.bounds()).reduce(|a, b| {
            mandrake_tag::Rect::new(
                a.top.min(b.top),
                a.left.min(b.left),
                a.bottom.max(b.bottom),
                a.right.max(b.right),
            )
        }) else {
            return;
        };
        let Self {
            dialog_overlay,
            dialog,
            revision,
            scaler,
        } = self;
        let canvas = dialogs.menu_canvas();
        if *revision != canvas.revision {
            let rgba = canvas.canvas.to_rgba();
            match dialog.as_ref() {
                Some(i) => OverlayRenderer::update_image(queue, i, &rgba),
                None => {
                    *dialog =
                        Some(dialog_overlay.create_image(device, queue, CANVAS.0, CANVAS.1, &rgba));
                }
            }
            *revision = canvas.revision;
        }
        let Some(i) = dialog.as_ref() else {
            return;
        };
        let mut draw = OverlayDraw::at(OverlayLayer::Dialog, i, b.left, b.top, 0xff);
        draw.src = [b.left, b.top, b.right - b.left, b.bottom - b.top];
        draw.dst = draw.src;
        let layer = scaler.layer_view(device, CANVAS);
        dialog_overlay.encode_cleared(device, queue, encoder, layer, CANVAS, &[draw]);
        let fit = quit_dialog_fit(ui);
        scaler.composite_into(
            queue,
            encoder,
            target,
            Some([fit.origin.0, fit.origin.1, fit.size.0, fit.size.1]),
            size,
            filter,
        );
    }
}
