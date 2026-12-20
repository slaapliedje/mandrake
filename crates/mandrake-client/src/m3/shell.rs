use std::path::{Path, PathBuf};
use std::time::Duration;

use mandrake_common::FourCC;
use mandrake_rec::m3::M3MonsterInitializer;
#[cfg(all(test, feature = "slow-tests"))]
use mandrake_rec::m3::M3Thumbnail;
use mandrake_rec::saved_game::Snapshot;
use tracing::{info, warn};
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;

use crate::app::game_scene::{FrameScene, GameScene, SceneFrame};
use crate::app::shell::ShellHost;
use crate::args::Args;
use crate::audio_out::AudioLink;
use crate::clock::Instant;
use crate::controls::{self, Controls};
use crate::game_speed::GAME_SPEEDS;
use crate::ui_scale::UiFilter;

use super::map::{M3Map, load_m3_map_by_id_with_options, load_m3_map_with_options};
use super::recording::M3LiveRecorder;

use super::game_scene::{DEFAULT_SPEED_INDEX, M3OverlayRequest, M3WindowApp};
use super::headless::run_m3_headless;

pub(super) const M3_RESTORE_FRAME_BUDGET: Duration = Duration::from_millis(25);

pub(super) enum M3Mode {
    Menu,
    Restoring {
        app: Box<M3WindowApp>,
        target_tick: u32,
    },
    Game(Box<M3WindowApp>),
    NetGame(Box<M3WindowApp>),
}

pub(super) struct M3ShellApp {
    pub(super) args: Args,
    pub(super) game_dir: PathBuf,
    pub(super) controls: Controls,
    pub(super) audio: Option<AudioLink>,
    pub(super) ui_filter: Option<UiFilter>,
    pub(super) menus: crate::m3_menu::M3Menus,
    pub(super) mode: M3Mode,
    pub(super) size: (u32, u32),
    pub(super) ui: Option<crate::ui_scale::UiScale>,
    pub(super) pending_snapshot: bool,
    pub(super) pending_saves: Vec<crate::m3_menu::M3SaveRequest>,
    pub(super) window: Option<std::sync::Arc<winit::window::Window>>,
    pub(super) focused: bool,
    pub(super) os_cursor_hidden: bool,
    pub(super) saved_ao_config: Option<mandrake_render::GtaoConfig>,
    pub(super) saved_sound_config: Option<(bool, crate::args::ReverbMode)>,
    pub(super) saved_console_registry: Option<crate::dev_console::CvarRegistry>,
    pub(super) exit: bool,
}

impl M3ShellApp {
    pub(super) fn new(
        args: Args,
        game_dir: PathBuf,
        controls: Controls,
        audio: Option<AudioLink>,
        ui_filter: Option<UiFilter>,
        menu_filter: mandrake_view::interface_picture::InterfaceFilter,
    ) -> anyhow::Result<Self> {
        let menus = crate::m3_menu::M3Menus::new(&game_dir, &args, audio.clone(), menu_filter)?;
        Ok(Self::with_menus(
            args, game_dir, controls, audio, ui_filter, menus,
        ))
    }

    pub(super) fn with_menus(
        args: Args,
        game_dir: PathBuf,
        controls: Controls,
        audio: Option<AudioLink>,
        ui_filter: Option<UiFilter>,
        menus: crate::m3_menu::M3Menus,
    ) -> Self {
        let size = (args.width, args.height);
        Self {
            args,
            game_dir,
            controls,
            audio,
            ui_filter,
            menus,
            mode: M3Mode::Menu,
            size,
            ui: None,
            pending_snapshot: false,
            pending_saves: Vec::new(),
            window: None,
            focused: true,
            os_cursor_hidden: false,
            saved_ao_config: None,
            saved_sound_config: None,
            saved_console_registry: None,
            exit: false,
        }
    }

    fn capture_console_state_from(&mut self, app: &M3WindowApp) {
        self.args.resolution_scale = app.args.resolution_scale;
        self.args.fire = app.args.fire;
        self.args.lighting = app.args.lighting;
        self.args.hrtf = app.args.hrtf;
        self.args.async_streaming = app.args.async_streaming;
        self.args.stream_budget_mb = app.args.stream_budget_mb;
        self.controls.options = app.controls.options;
        self.saved_ao_config = Some(app.ao_config);
        self.saved_sound_config = Some((app.audio.sound_3d(), app.audio.reverb_mode()));
        self.saved_console_registry = Some(app.dev_console.registry.clone());
    }

    fn apply_saved_console_state(&self, app: &mut M3WindowApp) {
        app.window = self.window.clone();
        app.focused = self.focused;
        if let Some(ao) = self.saved_ao_config {
            app.ao_config = ao;
        }
        if let Some((sound_3d, reverb)) = self.saved_sound_config {
            app.audio.apply_sound_config(sound_3d, reverb);
        }
        if let Some(reg) = self.saved_console_registry.as_ref() {
            app.dev_console.registry = reg.clone();
        }
    }

    pub(super) fn drop_active_game(&mut self) {
        self.pending_snapshot = false;
        self.pending_saves.clear();
        match std::mem::replace(&mut self.mode, M3Mode::Menu) {
            M3Mode::Game(mut app) | M3Mode::NetGame(mut app) => {
                self.capture_console_state_from(&app);
                app.finish();
                app.release_gpu();
                crate::crash_report::enter_menu("myth3");
            }
            M3Mode::Restoring { mut app, .. } => {
                app.audio.stop_all();
                app.release_gpu();
                crate::crash_report::enter_menu("myth3");
            }
            M3Mode::Menu => {}
        }
    }

    pub(super) fn write_save_now(
        &mut self,
        req: crate::m3_menu::M3SaveRequest,
        snapshot: Option<Snapshot>,
    ) {
        let is_quicksave = matches!(req, crate::m3_menu::M3SaveRequest::Quicksave);
        let Some(saves_dir) = self.menus.our_saves_dir().map(Path::to_path_buf) else {
            warn!("Myth III: no saves directory configured");
            if is_quicksave && let M3Mode::Game(app) = &mut self.mode {
                app.notify_quicksave(false);
            }
            let step = self.menus.notify_game_saved(None);
            self.apply_menu_step(step);
            return;
        };
        let name = match req {
            crate::m3_menu::M3SaveRequest::Named(name) => name,
            crate::m3_menu::M3SaveRequest::Autosave => self.menus.autosave_name(),
            crate::m3_menu::M3SaveRequest::Quicksave => self.menus.quicksave_name(),
        };
        let saved = if let M3Mode::Game(app) = &self.mode {
            app.build_save_recording(snapshot).and_then(|mut rec| {
                match crate::m3_menu::write_m3_save_file(
                    &saves_dir,
                    &app.map.archive,
                    &name,
                    &mut rec,
                ) {
                    Ok(file) => {
                        info!(
                            "Myth III: saved game '{}' at tick {} -> {}",
                            file.name.to_plain_utf8(),
                            file.end_tick,
                            file.path.display()
                        );
                        Some(file)
                    }
                    Err(e) => {
                        warn!("Myth III: failed to write saved game: {e}");
                        None
                    }
                }
            })
        } else {
            None
        };
        if is_quicksave && let M3Mode::Game(app) = &mut self.mode {
            app.notify_quicksave(saved.is_some());
        }
        let step = self.menus.notify_game_saved(saved);
        self.apply_menu_step(step);
    }

    pub(super) fn apply_menu_step(&mut self, step: crate::m3_menu::M3MenuStep) {
        if step.drop_game {
            self.drop_active_game();
        }
        if let Some(paused) = step.paused
            && let M3Mode::Game(app) = &mut self.mode
        {
            app.hud_state.paused = paused;
        }
        if step.take_snapshot {
            self.pending_snapshot = true;
        }
        for req in step.save_game {
            match req {
                crate::m3_menu::M3SaveRequest::Named(name) => {
                    let snap = self.menus.take_prompt_snapshot();
                    self.write_save_now(crate::m3_menu::M3SaveRequest::Named(name), snap);
                }
                other => self.pending_saves.push(other),
            }
        }
        if let Some(launch) = step.launch {
            match launch {
                crate::m3_menu::M3Launch::Quit => {
                    self.drop_active_game();
                    self.menus.disconnect_metaserver();
                    self.menus.net_mut().leave();
                    self.menus.stop_sound();
                    self.exit = true;
                }
                crate::m3_menu::M3Launch::Level {
                    level,
                    difficulty,
                    veterans,
                } => {
                    self.launch_level(level, difficulty, veterans);
                }
                crate::m3_menu::M3Launch::Film(path) => {
                    self.launch_film(&path, false);
                }
                crate::m3_menu::M3Launch::Restore(path) => {
                    self.launch_film(&path, true);
                }
                crate::m3_menu::M3Launch::NetGame(mesh) => {
                    self.launch_net_game(mesh);
                }
            }
        }
    }

    pub(super) fn launch_level(
        &mut self,
        level: FourCC,
        difficulty: i16,
        veterans: Vec<M3MonsterInitializer>,
    ) {
        self.menus.stop_sound();
        self.menus.clear_input();
        self.drop_active_game();
        match load_m3_map_by_id_with_options(
            &self.game_dir,
            level,
            &self.args.plugin,
            self.args.include_local(),
        ) {
            Ok(map) => {
                let mut args = self.args.clone();
                args.difficulty = difficulty;
                args.replay = None;
                args.mesh = Some(level.as_str().to_owned());
                let mut app = M3WindowApp::new_with_veterans(
                    args,
                    map,
                    self.controls.clone(),
                    self.audio.clone(),
                    self.ui_filter,
                    &veterans,
                );
                app.managed_by_menus = true;
                app.size = self.size;
                self.apply_saved_console_state(&mut app);
                app.set_last_recording_dir(self.menus.our_films_dir().map(Path::to_path_buf));
                app.begin_entry_fade();
                self.mode = M3Mode::Game(Box::new(app));
                let step = self.menus.notify_loaded();
                self.apply_menu_step(step);
                self.menus.clear_input();
            }
            Err(err) => {
                warn!("Myth III: failed to load level {level}: {err}");
                crate::crash_report::record_sim_stop("m3_load_failed", &err.to_string(), None);
                let step = self.menus.notify_load_failed(err.to_string());
                self.apply_menu_step(step);
            }
        }
    }

    pub(super) fn launch_film(&mut self, path: &Path, restore: bool) {
        self.menus.stop_sound();
        self.menus.clear_input();
        self.drop_active_game();
        match load_m3_map_with_options(&self.game_dir, Some(path), None, &[], false) {
            Ok(map) => {
                let mut args = self.args.clone();
                args.replay = Some(path.to_path_buf());
                args.mesh = None;
                let mut app = M3WindowApp::new(
                    args,
                    map,
                    self.controls.clone(),
                    self.audio.clone(),
                    self.ui_filter,
                );
                app.managed_by_menus = true;
                app.size = self.size;
                self.apply_saved_console_state(&mut app);
                if let Some(sim) = app.sim.as_ref() {
                    app.args.difficulty = sim.difficulty;
                }
                if restore {
                    app.replay_theater = None;
                    let target_tick = app.sim.as_ref().map_or(0, |s| s.data.film.header.end_tick);
                    self.mode = M3Mode::Restoring {
                        app: Box::new(app),
                        target_tick,
                    };
                    if target_tick == 0 {
                        let _ = self.step_restore(M3_RESTORE_FRAME_BUDGET);
                    }
                } else {
                    app.begin_entry_fade();
                    self.mode = M3Mode::Game(Box::new(app));
                    let step = self.menus.notify_loaded();
                    self.apply_menu_step(step);
                }
            }
            Err(err) => {
                warn!("Myth III: failed to load film {}: {err}", path.display());
                crate::crash_report::record_sim_stop("m3_film_load_failed", &err.to_string(), None);
                let step = self.menus.notify_load_failed(err.to_string());
                self.apply_menu_step(step);
            }
        }
    }

    pub(super) fn step_restore(&mut self, budget: Duration) -> bool {
        let _phase = crate::app::guard::enter_phase(crate::app::guard::HangPhase::M3Tick);
        let started = Instant::now();
        let (done, tick, err) = match &mut self.mode {
            M3Mode::Restoring { app, target_tick } => {
                let target = *target_tick;
                if let Some(sim) = app.sim.as_mut() {
                    let mut failed = None;
                    while sim.tick < target {
                        if let Err(stop) = sim.step() {
                            failed = Some(stop.reason);
                            break;
                        }
                        if let Some(rm) = app.ragdolls.as_mut() {
                            let deaths = sim.drain_death_events();
                            if !deaths.is_empty() {
                                rm.push_death_events(&deaths);
                            }
                            let explosions = sim.drain_explosion_events();
                            if !explosions.is_empty() {
                                rm.push_explosion_events(&explosions);
                            }
                            if rm.has_pending_or_active() {
                                rm.sync_and_step_from_sim(
                                    &app.map.archive,
                                    &app.map.mesh,
                                    sim,
                                    1.0 / 30.0,
                                );
                            }
                        } else {
                            let _ = sim.drain_death_events();
                            let _ = sim.drain_explosion_events();
                        }
                        if started.elapsed() >= budget {
                            break;
                        }
                    }
                    app.sim_tick = sim.tick;
                    (sim.tick >= target && failed.is_none(), sim.tick, failed)
                } else {
                    (false, 0, Some("Myth III restore: missing sim".to_owned()))
                }
            }
            _ => return false,
        };

        if let Some(reason) = err {
            warn!("Myth III restore failed at tick {tick}: {reason}");
            crate::crash_report::record_sim_stop("m3_restore_failed", &reason, None);
            self.drop_active_game();
            let step = self.menus.notify_load_failed(reason);
            self.apply_menu_step(step);
            return false;
        }

        let step = self.menus.notify_restoring(tick);
        self.apply_menu_step(step);

        if !done {
            return true;
        }

        if let M3Mode::Restoring { mut app, .. } = std::mem::replace(&mut self.mode, M3Mode::Menu) {
            let films_dir = self.menus.our_films_dir().map(Path::to_path_buf);
            let saved_observer = app
                .map
                .film
                .as_ref()
                .and_then(|f| f.header.saved_observer());
            if let Some(sim) = app.sim.as_ref() {
                app.sim_tick = sim.tick;
                app.latest_snapshot = Some(sim.snapshot());
                app.prev_snapshot = None;
                app.recording = M3LiveRecorder::from_restored(sim, films_dir);
            }
            app.is_replay = false;
            app.replay_theater = None;
            app.hud_state.status_bar_visible = false;
            app.restore_saved_camera(saved_observer);
            app.last_tick = Instant::now();
            app.sync_hud_from_snapshot();
            app.begin_entry_fade();
            self.mode = M3Mode::Game(app);
            let step = self.menus.notify_loaded();
            self.apply_menu_step(step);
            self.menus.clear_input();
        }
        false
    }

    pub(super) fn launch_net_game(&mut self, mesh: FourCC) {
        self.menus.stop_sound();
        self.menus.clear_input();
        self.drop_active_game();
        match self.menus.net_mut().take_game(&self.args, &self.game_dir) {
            Ok((net, map, sim)) => {
                let mut args = self.args.clone();
                args.replay = None;
                args.mesh = Some(mesh.as_str().to_owned());
                let mut app = M3WindowApp::new_network(
                    args,
                    map,
                    sim,
                    net,
                    self.controls.clone(),
                    self.audio.clone(),
                    self.ui_filter,
                );
                app.managed_by_menus = true;
                app.size = self.size;
                self.apply_saved_console_state(&mut app);
                app.begin_entry_fade();
                self.mode = M3Mode::NetGame(Box::new(app));
                let step = self.menus.notify_loaded();
                self.apply_menu_step(step);
                if let M3Mode::NetGame(app) = &self.mode
                    && let (Some(sim), Some(net)) = (app.sim.as_ref(), app.net.as_ref())
                {
                    self.menus.report_metaserver_game_started(sim, net);
                }
                self.menus.clear_input();
            }
            Err(err) => {
                warn!("Myth III: failed to load network map {mesh}: {err}");
                crate::crash_report::record_sim_stop("m3_net_load_failed", &err.to_string(), None);
                let step = self.menus.notify_load_failed(err.to_string());
                self.apply_menu_step(step);
                self.menus.reset_dialogs();
            }
        }
    }

    pub(super) fn finish_active_net_game_to_postgame(&mut self) {
        let M3Mode::NetGame(mut app) = std::mem::replace(&mut self.mode, M3Mode::Menu) else {
            return;
        };
        self.capture_console_state_from(&app);
        let report = app.postgame_report();
        let veterans = app.map_end_veterans();
        if let (Some(sim), Some(net)) = (app.sim.as_ref(), app.net.as_ref()) {
            self.menus.report_metaserver_game_score(sim, net);
        }
        if let Some(net) = app.net.take() {
            self.menus.net_mut().hold(net);
        }
        app.finish();
        app.release_gpu();
        crate::crash_report::enter_menu("myth3");
        self.menus.clear_input();
        self.menus.reset_dialogs();
        let step = self.menus.notify_map_over(report, veterans);
        self.apply_menu_step(step);
    }

    pub(super) fn pump_net_game_events(&mut self) {
        let can_open_trade = self.menus.can_open_unit_trading();
        let events = match &mut self.mode {
            M3Mode::NetGame(app) => {
                let mut out = Vec::new();
                if let Some(net) = app.net.as_mut() {
                    out.extend(net.play.take_session_events());
                    if let Some(sim) = app.sim.as_ref() {
                        out.extend(net.trading_events(sim, can_open_trade));
                    }
                }
                out
            }
            _ => Vec::new(),
        };
        if events.is_empty() {
            return;
        }
        let step = match &mut self.mode {
            M3Mode::NetGame(app) => self.menus.feed_net_events(events, app.net.as_deref_mut()),
            _ => self.menus.feed_net_events(events, None),
        };
        self.apply_menu_step(step);
    }

    pub(super) fn finish_active_game_to_postgame(&mut self) {
        let M3Mode::Game(mut app) = std::mem::replace(&mut self.mode, M3Mode::Menu) else {
            return;
        };
        self.capture_console_state_from(&app);
        let report = app.postgame_report();
        let veterans = app.map_end_veterans();
        app.finish();
        app.release_gpu();
        self.menus.clear_input();
        let step = self.menus.notify_map_over(report, veterans);
        self.apply_menu_step(step);
    }
    pub(super) fn apply_pending_overlay(&mut self) {
        let req = match &mut self.mode {
            M3Mode::Game(app) | M3Mode::NetGame(app) => app.take_pending_menu_overlay(),
            _ => None,
        };
        if let Some(req) = req {
            let step = match req {
                M3OverlayRequest::Pause => {
                    self.menus.clear_input();
                    self.menus.open_pause()
                }
                M3OverlayRequest::Hints => {
                    self.menus.clear_input();
                    self.menus.open_hints()
                }
                M3OverlayRequest::Quicksave => self.menus.quicksave(),
            };
            self.apply_menu_step(step);
        }
    }

    pub(super) fn sync_menus_idle(&mut self, ui: crate::ui_scale::UiScale) {
        // Step once into Playing(None) so M3Dialogs drops any closed overlay dialog and its pending
        // cancel-item press before the next Pause/Hints/UnitTrading open.
        if matches!(self.mode, M3Mode::Game(_) | M3Mode::NetGame(_))
            && !self.menus.has_overlay()
            && !self.menus.is_net_loading()
        {
            self.menus.clear_input();
            let _ = match &mut self.mode {
                M3Mode::NetGame(app) => self.menus.step_with_game(ui, app.net.as_deref_mut()),
                _ => self.menus.step(ui),
            };
        }
    }

    pub(super) fn step_active_overlay(&mut self, ui: crate::ui_scale::UiScale) -> bool {
        if !self.menus.has_overlay() {
            return false;
        }
        let step = match &mut self.mode {
            M3Mode::NetGame(app) => {
                self.menus
                    .step_with_game_and_sim(ui, app.net.as_deref_mut(), app.sim.as_ref())
            }
            _ => self.menus.step(ui),
        };
        self.apply_menu_step(step);
        if matches!(self.mode, M3Mode::Menu | M3Mode::Restoring { .. }) {
            let _ = self.menus.step(ui);
            return true;
        }
        self.sync_menus_idle(ui);
        false
    }

    pub(super) fn set_os_cursor_visible(&mut self, visible: bool) {
        let want_hidden = !visible && self.menus.has_cursor();
        if self.os_cursor_hidden != want_hidden {
            if let Some(window) = &self.window {
                window.set_cursor_visible(!want_hidden);
            }
            self.os_cursor_hidden = want_hidden;
        }
    }
}

impl GameScene for M3ShellApp {
    fn opening_title(&self) -> Option<String> {
        Some(self.title())
    }

    fn hides_system_cursor(&self) -> bool {
        self.menus.has_cursor() && !self.dev_console_open()
    }

    fn dev_console_open(&self) -> bool {
        !self.menus.has_overlay()
            && matches!(
                &self.mode,
                M3Mode::Game(app) | M3Mode::NetGame(app) if app.dev_console.is_open()
            )
    }

    fn on_window(&mut self, _host: &ShellHost, window: &std::sync::Arc<winit::window::Window>) {
        self.window = Some(std::sync::Arc::clone(window));
        match &mut self.mode {
            M3Mode::Game(app) | M3Mode::NetGame(app) | M3Mode::Restoring { app, .. } => {
                app.window = Some(std::sync::Arc::clone(window));
            }
            M3Mode::Menu => {}
        }
        let wake_window = std::sync::Arc::clone(window);
        let waker: mandrake_net::transport::Waker = std::sync::Arc::new(move || {
            wake_window.request_redraw();
        });
        self.menus.set_net_waker(Some(waker.clone()));
        if let M3Mode::NetGame(app) = &mut self.mode
            && let Some(net) = app.net.as_mut()
        {
            net.play.set_waker(Some(waker));
        }
        if self.hides_system_cursor() {
            window.set_cursor_visible(false);
            self.os_cursor_hidden = true;
        }
    }

    fn finish(&mut self) {
        self.set_os_cursor_visible(true);
        self.menus.stop_sound();
        self.menus.clear_input();
        self.drop_active_game();
        self.menus.disconnect_metaserver();
        self.menus.net_mut().leave();
    }

    fn on_event(&mut self, host: &mut ShellHost, event_loop: &ActiveEventLoop, event: WindowEvent) {
        host.scene_event(self, event_loop, event);
    }

    fn on_wait(&mut self, host: &mut ShellHost, event_loop: &ActiveEventLoop) {
        host.scene_wait(self, event_loop);
    }

    fn game_tick(&self) -> Option<u32> {
        match &self.mode {
            M3Mode::Game(app) | M3Mode::NetGame(app) | M3Mode::Restoring { app, .. } => {
                Some(app.sim_tick)
            }
            M3Mode::Menu => None,
        }
    }

    fn release_gpu(&mut self) -> bool {
        self.set_os_cursor_visible(true);
        self.window = None;
        self.menus.release_gpu();
        match &mut self.mode {
            M3Mode::Game(app) | M3Mode::NetGame(app) | M3Mode::Restoring { app, .. } => {
                app.release_gpu();
            }
            M3Mode::Menu => {}
        }
        true
    }
}

impl FrameScene for M3ShellApp {
    fn title(&self) -> String {
        match &self.mode {
            M3Mode::Menu => crate::m3_menu::M3_MENU_TITLE.to_owned(),
            M3Mode::Restoring { app, .. } | M3Mode::Game(app) | M3Mode::NetGame(app) => app.title(),
        }
    }

    fn window_event(&mut self, event: &WindowEvent, size: (u32, u32)) {
        self.size = size;
        if let WindowEvent::Focused(focused) = event {
            self.focused = *focused;
            if let M3Mode::Game(app) | M3Mode::NetGame(app) | M3Mode::Restoring { app, .. } =
                &mut self.mode
            {
                app.focused = *focused;
            }
        }
        if matches!(self.mode, M3Mode::Menu | M3Mode::Restoring { .. }) || self.menus.has_overlay()
        {
            match event {
                WindowEvent::CursorEntered { .. } => {
                    self.set_os_cursor_visible(false);
                }
                WindowEvent::CursorMoved { position, .. } => {
                    self.set_os_cursor_visible(false);
                    self.menus
                        .record_cursor(position.x.floor() as i32, position.y.floor() as i32);
                }
                WindowEvent::CursorLeft { .. } | WindowEvent::Focused(false) => {
                    self.set_os_cursor_visible(true);
                    self.menus.clear_cursor();
                }
                _ => {}
            }
            self.menus.on_window_event(event);
            return;
        }
        if let M3Mode::Game(app) | M3Mode::NetGame(app) = &mut self.mode {
            app.suppress_hud_cursor = false;
            app.window_event(event, size);
            let confined_mouse = app.mouse;
            self.apply_pending_overlay();
            let show_os_cursor = self.dev_console_open();
            match event {
                WindowEvent::CursorEntered { .. } => {
                    self.set_os_cursor_visible(show_os_cursor);
                }
                WindowEvent::CursorMoved { position, .. } => {
                    self.set_os_cursor_visible(show_os_cursor);
                    self.menus
                        .record_cursor(position.x.floor() as i32, position.y.floor() as i32);
                }
                WindowEvent::CursorLeft { .. } => {
                    if let Some((x, y)) = confined_mouse {
                        self.set_os_cursor_visible(show_os_cursor);
                        self.menus.record_cursor(x.floor() as i32, y.floor() as i32);
                    } else {
                        self.set_os_cursor_visible(true);
                        self.menus.clear_cursor();
                    }
                }
                WindowEvent::Focused(false) => {
                    self.set_os_cursor_visible(true);
                    self.menus.clear_cursor();
                }
                _ => {
                    if confined_mouse.is_some() {
                        self.set_os_cursor_visible(show_os_cursor);
                    }
                }
            }
        }
    }

    fn frame(&mut self, frame: SceneFrame<'_>) {
        self.size = frame.size;
        self.ui = Some(frame.ui);
        if matches!(self.mode, M3Mode::Restoring { .. }) {
            let still_restoring = self.step_restore(M3_RESTORE_FRAME_BUDGET);
            if still_restoring || matches!(self.mode, M3Mode::Menu) {
                let step = self.menus.step(frame.ui);
                self.apply_menu_step(step);
                let mut iface = mandrake_render::InterfaceFrame {
                    device: frame.device,
                    queue: frame.queue,
                    encoder: frame.encoder,
                    target: frame.interface,
                    format: frame.formats.interface,
                    size: frame.size,
                };
                let _phase = crate::app::guard::enter_phase(crate::app::guard::HangPhase::M3Render);
                self.menus.draw(&mut iface, frame.ui, true);
                return;
            }
            self.sync_menus_idle(frame.ui);
        }

        if matches!(self.mode, M3Mode::Menu) {
            let step = self.menus.step(frame.ui);
            self.apply_menu_step(step);
            if matches!(self.mode, M3Mode::Menu | M3Mode::Restoring { .. }) {
                let mut iface = mandrake_render::InterfaceFrame {
                    device: frame.device,
                    queue: frame.queue,
                    encoder: frame.encoder,
                    target: frame.interface,
                    format: frame.formats.interface,
                    size: frame.size,
                };
                let _phase = crate::app::guard::enter_phase(crate::app::guard::HangPhase::M3Render);
                self.menus.draw(&mut iface, frame.ui, true);
                return;
            }
            self.sync_menus_idle(frame.ui);
        }

        if self.step_active_overlay(frame.ui) {
            let mut iface = mandrake_render::InterfaceFrame {
                device: frame.device,
                queue: frame.queue,
                encoder: frame.encoder,
                target: frame.interface,
                format: frame.formats.interface,
                size: frame.size,
            };
            self.menus.draw(&mut iface, frame.ui, true);
            return;
        }

        if self.pending_snapshot || !self.pending_saves.is_empty() {
            let captured = if let M3Mode::Game(app) = &mut self.mode {
                Some(app.capture_thumbnail(frame.device, frame.queue, frame.formats))
            } else {
                None
            };
            if std::mem::take(&mut self.pending_snapshot)
                && let Some(snap) = captured.clone()
            {
                let step = self.menus.notify_snapshot(snap);
                self.apply_menu_step(step);
            }
            let pending = std::mem::take(&mut self.pending_saves);
            for req in pending {
                self.write_save_now(req, captured.clone());
            }
        }

        if let M3Mode::NetGame(app) = &self.mode
            && app.wants_exit()
        {
            self.finish_active_net_game_to_postgame();
            let _ = self.menus.step(frame.ui);
            let mut iface = mandrake_render::InterfaceFrame {
                device: frame.device,
                queue: frame.queue,
                encoder: frame.encoder,
                target: frame.interface,
                format: frame.formats.interface,
                size: frame.size,
            };
            self.menus.draw(&mut iface, frame.ui, true);
            return;
        }

        if let M3Mode::Game(app) = &self.mode
            && app.wants_exit()
        {
            self.finish_active_game_to_postgame();
            let _ = self.menus.step(frame.ui);
            let mut iface = mandrake_render::InterfaceFrame {
                device: frame.device,
                queue: frame.queue,
                encoder: frame.encoder,
                target: frame.interface,
                format: frame.formats.interface,
                size: frame.size,
            };
            self.menus.draw(&mut iface, frame.ui, true);
            return;
        }

        let SceneFrame {
            device,
            queue,
            encoder,
            color,
            interface,
            size,
            formats,
            ui,
            flush_streaming,
        } = frame;

        if let M3Mode::Game(app) | M3Mode::NetGame(app) = &mut self.mode {
            app.suppress_hud_cursor = self.menus.has_overlay();
            app.frame(SceneFrame {
                device,
                queue,
                encoder,
                color,
                interface,
                size,
                formats,
                ui,
                flush_streaming,
            });
            if matches!(self.mode, M3Mode::NetGame(_)) {
                let had_overlay = self.menus.has_overlay();
                self.pump_net_game_events();
                if matches!(self.mode, M3Mode::Menu) {
                    let mut iface = mandrake_render::InterfaceFrame {
                        device,
                        queue,
                        encoder,
                        target: interface,
                        format: formats.interface,
                        size,
                    };
                    self.menus.draw(&mut iface, ui, true);
                    return;
                }
                if !had_overlay && self.menus.has_overlay() {
                    let _ = self.step_active_overlay(ui);
                }
            }
            let meta_step = match &mut self.mode {
                M3Mode::NetGame(app) => self.menus.poll_metaserver_in_game(app.net.as_deref_mut()),
                M3Mode::Game(_) => self.menus.poll_metaserver_in_game(None),
                _ => crate::m3_menu::M3MenuStep::default(),
            };
            self.apply_menu_step(meta_step);
            if matches!(self.mode, M3Mode::Menu) {
                let mut iface = mandrake_render::InterfaceFrame {
                    device,
                    queue,
                    encoder,
                    target: interface,
                    format: formats.interface,
                    size,
                };
                self.menus.draw(&mut iface, ui, true);
                return;
            }
            if self.menus.has_overlay() {
                let mut iface = mandrake_render::InterfaceFrame {
                    device,
                    queue,
                    encoder,
                    target: interface,
                    format: formats.interface,
                    size,
                };
                self.menus.draw(&mut iface, ui, false);
            }
        }
    }

    fn wants_exit(&self) -> bool {
        self.exit
    }

    fn submitted(&mut self, submit_ms: f32, present_ms: f32) {
        if let M3Mode::Game(app) | M3Mode::NetGame(app) = &mut self.mode {
            app.submitted(submit_ms, present_ms);
        }
    }

    fn shot_info(&self, size: (u32, u32)) -> crate::screenshot::ShotInfo {
        match &self.mode {
            M3Mode::Game(app) | M3Mode::NetGame(app) | M3Mode::Restoring { app, .. } => {
                app.shot_info(size)
            }
            M3Mode::Menu => crate::screenshot::ShotInfo {
                film: None,
                mesh: crate::m3_menu::M3_MENU_TITLE.to_owned(),
                mesh_id: String::new(),
                difficulty: None,
                tick: 0,
                subtitle: None,
                size,
                observer: [0.0; 6],
                view_camera: [0.0; 6],
                game_speed: GAME_SPEEDS[DEFAULT_SPEED_INDEX],
                paused: false,
                selection: Vec::new(),
                fraction: 0,
                sampling: crate::screenshot::ShotInfo::sampling_name(self.args.sampling),
                fog: self.args.fog.unwrap_or(crate::args::Fog::Engine),
                fog_seconds: 0.0,
                reflection_soft_edge: false,
                hover: None,
                caps_lock: false,
                overhead_map: false,
                ui_scale: self.ui.and_then(crate::screenshot::ShotInfo::ui_scale_name),
                argv: std::env::args().collect(),
                cwd: std::env::current_dir().ok(),
            },
        }
    }

    fn print_line(&mut self, line: &str) {
        if let M3Mode::Game(app) | M3Mode::NetGame(app) | M3Mode::Restoring { app, .. } =
            &mut self.mode
        {
            app.print_line(line);
        }
    }

    fn flush_last_recording(&mut self) -> Option<std::path::PathBuf> {
        match &mut self.mode {
            M3Mode::Game(app) => app.flush_last_recording(),
            M3Mode::NetGame(app) => {
                if let Some(net) = app.net.as_mut() {
                    net.write_film(app.sim_tick);
                }
                None
            }
            M3Mode::Menu | M3Mode::Restoring { .. } => None,
        }
    }

    fn current_camera(&self) -> Option<[f32; 6]> {
        match &self.mode {
            M3Mode::Game(app) | M3Mode::NetGame(app) | M3Mode::Restoring { app, .. } => {
                app.current_camera()
            }
            M3Mode::Menu => None,
        }
    }

    fn take_fps_cap_override(&mut self) -> Option<crate::app::fps_cap::FpsCap> {
        match &mut self.mode {
            M3Mode::Game(app) | M3Mode::NetGame(app) | M3Mode::Restoring { app, .. } => {
                app.take_fps_cap_override()
            }
            M3Mode::Menu => None,
        }
    }

    fn take_ui_zoom_override(&mut self) -> Option<u16> {
        match &mut self.mode {
            M3Mode::Game(app) | M3Mode::NetGame(app) | M3Mode::Restoring { app, .. } => {
                app.take_ui_zoom_override()
            }
            M3Mode::Menu => None,
        }
    }
}

pub(crate) fn opens_m3_menus(args: &Args) -> bool {
    crate::args::wants_menu(args)
}

pub(super) fn run_m3_menu_window(args: &Args, game_dir: &Path) -> anyhow::Result<()> {
    let (controls, _) = controls::load(args.conf.as_deref(), false);
    let dir = game_dir.to_path_buf();
    ShellHost::new(args.clone()).run_scene(controls.clone(), |args, setup| {
        Ok(Box::new(M3ShellApp::new(
            args.clone(),
            dir,
            controls,
            setup.audio,
            setup.view.ui_filter,
            setup.menu_filter,
        )?))
    })
}

pub(super) fn run_m3_window(args: &Args, map: M3Map) -> anyhow::Result<()> {
    let (controls, _) = controls::load(args.conf.as_deref(), false);
    ShellHost::new(args.clone()).run_scene(controls.clone(), |args, setup| {
        let mut app = M3WindowApp::new(
            args.clone(),
            map,
            controls,
            setup.audio,
            setup.view.ui_filter,
        );
        app.set_last_recording_dir(crate::m3_menu::our_m3_films_dir());
        Ok(Box::new(app))
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn run_m3_net_window(
    args: &Args,
    game_dir: &Path,
    mut net: super::net::M3NetWindow,
) -> anyhow::Result<()> {
    let (map, sim) = net.load(game_dir)?;
    let (controls, _) = controls::load(args.conf.as_deref(), false);
    ShellHost::new(args.clone()).run_scene(controls.clone(), |args, setup| {
        let app = M3WindowApp::new_network(
            args.clone(),
            map,
            sim,
            Box::new(net),
            controls,
            setup.audio,
            setup.view.ui_filter,
        );
        Ok(Box::new(app))
    })
}

pub(crate) fn run_m3(args: &Args, game_dir: &Path) -> anyhow::Result<()> {
    if opens_m3_menus(args) {
        return run_m3_menu_window(args, game_dir);
    }
    let map = load_m3_map_with_options(
        game_dir,
        args.replay.as_deref(),
        args.mesh.as_deref().or(args.play.as_deref()),
        &args.plugin,
        args.include_local(),
    )?;
    if args.is_headless() {
        run_m3_headless(args, &map)
    } else {
        run_m3_window(args, map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn m3_shell_app_game_tick_reflects_active_mode() {
        let tmp = std::env::temp_dir().join(format!(
            "mandrake-m3-shell-tick-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("tags")).unwrap();
        let mono = mandrake_tag::write_monolith(
            &mandrake_tag::SBMonoHeader {
                r#type: 3,
                version: 0,
                name: mandrake_tag::encode_c_string("small"),
                description: [0; 64],
                entry_tag_count: 0,
                tag_list_count: 0,
                checksum: [0; 4],
                flags: 0,
                size: 0,
                header_checksum: [0; 4],
                padding: [0; 4],
                signature: mandrake_tag::SBMonoHeader::SIG_DNG2,
            },
            &[],
            &[],
        )
        .unwrap();
        std::fs::write(tmp.join("tags/small.tag"), mono).unwrap();

        let args = Args::parse_from(["mandrake", "--game", "myth3", "--mute"]);
        let menus = crate::m3_menu::M3Menus::new_headless(&tmp, &args, None).unwrap();
        let mut shell = M3ShellApp::with_menus(
            args.clone(),
            tmp.clone(),
            Controls::default(),
            None,
            None,
            menus,
        );
        assert_eq!(shell.game_tick(), None);

        let mut app = M3WindowApp::new(
            args.clone(),
            super::super::game_scene::tests::synthetic_m3_map(2, 1),
            Controls::default(),
            None,
            None,
        );
        app.sim_tick = 450;
        shell.mode = M3Mode::Restoring {
            app: Box::new(app),
            target_tick: 900,
        };
        assert_eq!(shell.game_tick(), Some(450));

        if let M3Mode::Restoring { mut app, .. } = std::mem::replace(&mut shell.mode, M3Mode::Menu)
        {
            app.sim_tick = 1200;
            shell.mode = M3Mode::Game(app);
        }
        assert_eq!(shell.game_tick(), Some(1200));

        if let M3Mode::Game(mut app) = std::mem::replace(&mut shell.mode, M3Mode::Menu) {
            app.sim_tick = 2400;
            shell.mode = M3Mode::NetGame(app);
        }
        assert_eq!(shell.game_tick(), Some(2400));

        shell.mode = M3Mode::Menu;
        assert_eq!(shell.game_tick(), None);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
