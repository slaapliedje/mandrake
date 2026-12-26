use crate::app::ClientApp;
use crate::app::frame_budget;
use crate::app::game_scene::GameScene;
use crate::app::recording::FilmFile;
use crate::app::shell::{MENU_HIDDEN_WAKE, ShellHost, set_window_title};
use crate::app::shell_game::{LoadFlow, LoadTimes, MapRun, Rebuilds};
use crate::app::shell_menu::{MENU_TITLE, Menu};
use crate::args;
use crate::audio_out::AudioOutput;
use crate::clock::Instant;
use crate::startup::Startup;
use std::sync::Arc;
use std::time::Duration;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::window::Window;

const NET_HIDDEN_WAKE: Duration = Duration::from_millis(5);

pub(crate) struct Myth2Scene {
    pub(crate) pending_net: Option<crate::net_game::NetPlay>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) connecting: Option<crate::net_game::Connecting>,
    #[cfg(target_arch = "wasm32")]
    pub(super) connecting: Option<crate::web::Connecting>,
    pub(super) net_clock: Instant,
    pub(super) net_announced: bool,
    pub(super) metaserver: crate::metaserver::MetaserverConnection,
    pub(super) metaserver_waker_set: bool,
    pub(super) recording_stream: crate::metaserver::MetaserverRecordingStream,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) pending_proxy_peers: Vec<crate::net_game::PendingProxyPeer>,
    pub(super) foundation_checksum: u32,
    pub(super) active_metaserver_game_id: u32,
    pub(super) metaserver_user_id: u32,
    pub(super) disk_host_override: Option<String>,
    pub(super) last_net_settings: Option<mandrake_session::net::NetSettings>,
    #[cfg(target_arch = "wasm32")]
    web_frames: u64,
    pub(crate) app: Option<ClientApp>,
    pub(super) menu: Option<Menu>,
    pub(super) load: LoadFlow,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) bg_load: Option<crate::app::shell_game::BackgroundLoad>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) retiring_loads: Vec<std::thread::JoinHandle<()>>,
    pub(super) pending_map: Option<Startup>,
    pub(super) pending_args: Option<crate::args::Args>,
    pub(super) load_times: LoadTimes,
    pub(super) started: Instant,
    pub(crate) rebuilds: Option<Rebuilds>,
    pub(super) front_end_had_input: bool,
    pub(super) dialog_ui: Option<(u32, u32)>,
    pub(super) modeless_press: bool,
    pub(super) budget_dialog: Option<Menu>,
    pub(super) plugin_fetch: crate::plugin_fetch::PluginFetchController,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) peer_hash_cache: mandrake_net::plugin_transfer::HostPluginHashCache,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) pending_invite_join: Option<crate::invite::PendingInviteJoin>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) pending_invite_address: Option<String>,
}

impl Myth2Scene {
    pub(crate) fn new() -> Self {
        Self {
            pending_net: None,
            connecting: None,
            net_clock: Instant::now(),
            net_announced: false,
            metaserver: crate::metaserver::MetaserverConnection::new(),
            metaserver_waker_set: false,
            recording_stream: crate::metaserver::MetaserverRecordingStream::new(),
            #[cfg(not(target_arch = "wasm32"))]
            pending_proxy_peers: Vec::new(),
            foundation_checksum: 0,
            active_metaserver_game_id: 0,
            metaserver_user_id: 0,
            disk_host_override: None,
            last_net_settings: None,
            #[cfg(target_arch = "wasm32")]
            web_frames: 0,
            app: None,
            menu: None,
            load: LoadFlow::default(),
            #[cfg(not(target_arch = "wasm32"))]
            bg_load: None,
            #[cfg(not(target_arch = "wasm32"))]
            retiring_loads: Vec::new(),
            pending_map: None,
            pending_args: None,
            load_times: LoadTimes::default(),
            started: Instant::now(),
            rebuilds: None,
            front_end_had_input: true,
            dialog_ui: None,
            modeless_press: false,
            budget_dialog: None,
            plugin_fetch: crate::plugin_fetch::PluginFetchController::new(),
            #[cfg(not(target_arch = "wasm32"))]
            peer_hash_cache: mandrake_net::plugin_transfer::HostPluginHashCache::default(),
            #[cfg(not(target_arch = "wasm32"))]
            pending_invite_join: None,
            #[cfg(not(target_arch = "wasm32"))]
            pending_invite_address: None,
        }
    }

    pub(crate) fn start_map(&mut self, host: &mut ShellHost, start: Startup, run: MapRun) {
        if host.window().is_none() {
            host.fullscreen_setting = start.interface.fullscreen;
        }
        let film_plugin_names = start.film_plugin_names.clone();
        let mut app = ClientApp::for_map(host, &host.args, start, run);
        if let Some(net) = self.pending_net.take() {
            app.net_strings = crate::net_game::networking_strings(&host.args.archive);
            app.net = Some(net);
        }
        if run == MapRun::Direct
            && args::records_direct_game(&host.args)
            && let Some(file) = FilmFile::for_archive(&host.args.archive)
        {
            let game_dir = file.game_dir().to_path_buf();
            app.start_recording(&host.args, &game_dir, Some(file));
        }
        app.report_enter_map(&host.args, &film_plugin_names);
        self.app = Some(app);
    }

    pub(crate) fn start_menu(&mut self, host: &mut ShellHost) -> anyhow::Result<()> {
        let link = host.audio.as_ref().map(AudioOutput::link);
        let game_dir = host.args.archive.parent().and_then(std::path::Path::parent);
        let persist = crate::conf::persist_imported_profile(
            host.args.conf.as_deref(),
            host.args.is_headless(),
        );
        self.disk_host_override =
            crate::settings::load_user_metaserver_settings_with_persist(game_dir, persist)
                .ok()
                .and_then(|s| s.host_override);
        let menu = Menu::new(&host.args, link)?;
        if host.args.metaserver_plugin.is_none()
            && let Some(plugin) = menu.metaserver_plugin()
        {
            host.args.metaserver_plugin = Some(plugin.to_owned());
        }
        if host.window().is_none() {
            host.fullscreen_setting = menu.config.fullscreen;
        }
        self.menu = Some(menu);
        if let Some(menu) = self.menu.as_mut() {
            menu.sync_menu_console_initial(host);
            if host.args.console_open {
                menu.menu_console.open();
            }
        }
        crate::crash_report::enter_menu("myth2");
        Ok(())
    }

    pub(super) fn attach_map(&mut self, host: &ShellHost) {
        let (Some(app), Some(window), Some(gpu)) = (&mut self.app, host.window(), host.gpu())
        else {
            return;
        };
        app.sync_map_reverb();
        app.attach_window(window.clone(), host.window_facts);
        set_window_title(window, &app.title());
        gpu.top_up_bar();
        app.attach_gpu(gpu);
    }

    fn after_map_event(&mut self, host: &mut ShellHost, event_loop: &ActiveEventLoop) {
        let Some(app) = self.app.as_mut() else {
            return;
        };
        host.ui_mode = app.ui_mode;
        if let Some(pct) = app.night_brightness_override.take() {
            host.args.night_brightness = Some(pct);
        }
        if let Some(cap) = app.fps_cap_override.take() {
            host.set_fps_cap_override(cap);
        }
        host.view.water = app.console_view_water;
        host.view.water_maps = app.console_view_water_maps.clone();
        let granted = app.granted_window_size.take();
        let quit = std::mem::take(&mut app.quit_requested);
        let map_over = app.map_over.take();
        if let Some(size) = granted {
            host.resized(self, size);
        }
        if quit {
            host.quit(self, event_loop);
        } else if let Some(report) = map_over {
            if self.menu.is_some() {
                self.map_over(host, report, event_loop);
                if let Some(window) = host.window() {
                    window.request_redraw();
                }
            } else {
                host.quit(self, event_loop);
            }
        }
    }

    fn redraw(&mut self, host: &mut ShellHost, event_loop: &ActiveEventLoop) {
        #[cfg(target_arch = "wasm32")]
        {
            self.web_frames += 1;
            if self.web_frames.is_power_of_two() || self.web_frames.is_multiple_of(1800) {
                tracing::info!(
                    "web: frame {}, gpu {}, tick {:?}",
                    self.web_frames,
                    host.gpu().is_some(),
                    self.app.as_ref().map(|app| app.sim.current_tick)
                );
            }
        }
        #[cfg(target_arch = "wasm32")]
        if host.gpu().is_none() {
            if let Some(app) = self.app.as_mut() {
                app.hold_clock();
            }
            return;
        }
        #[cfg(target_arch = "wasm32")]
        host.apply_pending_size(self);
        host.frame_drawn();
        if self.menu.is_some() {
            let _phase = crate::app::guard::enter_phase(crate::app::guard::HangPhase::M2Render);
            self.session_frame(host, event_loop, true);
        } else if let Some(app) = self.app.as_mut() {
            let _phase = crate::app::guard::enter_phase(crate::app::guard::HangPhase::M2Render);
            let dialog = frame_budget::overlay_frame(&mut self.budget_dialog, &host.args, app);
            app.redraw(host.gpu().map(|gpu| gpu.frame_surface()), dialog);
        }
    }

    fn input(&mut self, host: &mut ShellHost, event_loop: &ActiveEventLoop, event: WindowEvent) {
        if self.app.is_none()
            && let Some(menu) = self.menu.as_mut()
        {
            match &event {
                WindowEvent::KeyboardInput { event: key, .. } => {
                    let mods = crate::controls::Modifiers {
                        ctrl: host.modifiers.control_key(),
                        shift: host.modifiers.shift_key(),
                        alt: host.modifiers.alt_key() || host.modifiers.super_key(),
                    };
                    let ev = crate::dev_console::DevConsoleKeyEvent::from_winit(key, mods);
                    let text_active = menu.has_active_text_input();
                    match menu
                        .menu_console
                        .handle_key_with_context(ev, text_active, true)
                    {
                        crate::dev_console::DevConsoleAction::Ignored => {}
                        crate::dev_console::DevConsoleAction::Opened => {
                            menu.cancel_pointer_tracking();
                            return;
                        }
                        crate::dev_console::DevConsoleAction::Closed
                        | crate::dev_console::DevConsoleAction::Consumed => {
                            return;
                        }
                        crate::dev_console::DevConsoleAction::Submit(line) => {
                            self.execute_menu_console_line(host, event_loop, &line);
                            return;
                        }
                    }
                }
                WindowEvent::MouseWheel { delta, .. } if menu.handle_console_wheel(*delta) => {
                    return;
                }
                WindowEvent::MouseInput { .. }
                | WindowEvent::CursorMoved { .. }
                | WindowEvent::CursorEntered { .. }
                | WindowEvent::CursorLeft { .. }
                    if menu.menu_console.is_open() =>
                {
                    return;
                }
                _ => {}
            }
        }
        if let Some(rect) = self.menu.as_ref().and_then(|menu| menu.modeless_rect()) {
            self.modeless_event(host, event, rect);
            self.after_map_event(host, event_loop);
            return;
        }
        match self.menu.as_mut().filter(|menu| menu.has_input()) {
            Some(menu) => {
                let dialog = menu.overlay_open();
                let over_map = self.app.as_mut().filter(|_| dialog);
                let mapped = over_map.as_ref().and_then(|a| a.event_for_dialog(&event));
                menu.window_event(mapped.as_ref().unwrap_or(&event), host.modifiers);
                if let Some(app) = over_map {
                    app.key_under_dialog(&event, host.modifiers);
                }
                if let (WindowEvent::Occluded(_), Some(app)) = (&event, self.app.as_mut()) {
                    app.window_event(event);
                }
            }
            None => {
                if let Some(app) = self.app.as_mut() {
                    app.window_event(event);
                }
            }
        }
        self.after_map_event(host, event_loop);
    }
}

impl GameScene for Myth2Scene {
    fn opening_title(&self) -> Option<String> {
        match &self.app {
            Some(app) => Some(app.title()),
            None if self.menu.is_some() || self.rebuilds.is_some() => Some(MENU_TITLE.to_owned()),
            None => None,
        }
    }

    fn dev_console_open(&self) -> bool {
        if let Some(app) = self.app.as_ref() {
            app.dev_console.is_open()
        } else {
            self.menu
                .as_ref()
                .is_some_and(|menu| menu.menu_console.is_open())
        }
    }

    fn finish(&mut self) {
        if let Some(app) = self.app.as_mut() {
            app.finish_recording();
        }
    }

    fn on_window(&mut self, host: &ShellHost, window: &Arc<Window>) {
        if let Some(app) = self.app.as_mut() {
            app.attach_window(window.clone(), host.window_facts);
        }
    }

    fn on_gpu(&mut self, host: &ShellHost, late: bool) {
        if let (Some(app), Some(gpu)) = (self.app.as_mut(), host.gpu()) {
            gpu.top_up_bar();
            app.attach_gpu(gpu);
            if late {
                app.hold_clock();
            }
        }
    }

    fn on_resize(&mut self, host: &mut ShellHost, size: PhysicalSize<u32>) {
        if let Some(app) = self.app.as_mut() {
            app.set_screen_size(size.width, size.height);
        }
        host.configure_surface(size);
        if let Some(app) = self.app.as_mut() {
            app.gpu_resized(size);
        }
    }

    fn on_event(&mut self, host: &mut ShellHost, event_loop: &ActiveEventLoop, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => host.quit(self, event_loop),
            WindowEvent::Resized(new_size) => {
                host.resized(self, new_size);
                host.follow_monitor();
            }
            WindowEvent::RedrawRequested => self.redraw(host, event_loop),
            event => self.input(host, event_loop, event),
        }
    }

    fn on_device_event(&mut self, _host: &mut ShellHost, event: winit::event::DeviceEvent) {
        if let winit::event::DeviceEvent::MouseMotion { delta: (dx, dy) } = event
            && (self.menu.is_none() || !self.front_end_had_input)
            && let Some(app) = self.app.as_mut()
        {
            app.on_mouse_motion(dx as f32, dy as f32);
        }
    }

    fn on_wait(&mut self, host: &mut ShellHost, event_loop: &ActiveEventLoop) {
        #[cfg(not(target_arch = "wasm32"))]
        crate::app::shell_game::reap_retiring_loads(&mut self.retiring_loads);
        self.wire_net_waker(host);
        if self.rebuilds.is_some() {
            self.rebuild_step(host, event_loop);
        }
        if host.fps_report_done(self, event_loop) {
            return;
        }
        let map_drives = self.app.is_some()
            && !matches!(self.load, LoadFlow::AttachGpu | LoadFlow::Loading { .. });
        let map_frame = self.app.as_mut().filter(|_| map_drives).is_some_and(|app| {
            let _phase = crate::app::guard::enter_phase(crate::app::guard::HangPhase::M2Tick);
            app.about_to_wait(event_loop)
        });
        if map_frame {
            host.pace_frame(event_loop);
        }
        if self.menu.is_some() {
            if host.window_facts.occluded {
                if !map_drives {
                    let woken = host.net_waker.is_some();
                    let wake = if self
                        .pending_net
                        .as_ref()
                        .is_some_and(|net| net.is_host() || !woken)
                    {
                        NET_HIDDEN_WAKE
                    } else {
                        MENU_HIDDEN_WAKE
                    };
                    event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + wake));
                }
                let _phase = crate::app::guard::enter_phase(crate::app::guard::HangPhase::M2Tick);
                self.session_frame(host, event_loop, false);
            } else if !map_drives {
                host.pace_frame(event_loop);
            }
        }
        self.after_map_event(host, event_loop);
    }

    fn on_wake(&mut self, host: &mut ShellHost) {
        self.net_wake(host);
    }

    fn game_tick(&self) -> Option<u32> {
        self.app.as_ref().map(|app| app.sim.current_tick)
    }

    fn release_gpu(&mut self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some(mut bg) = self.bg_load.take() {
                bg.cancel_and_join();
            }
            for handle in self.retiring_loads.drain(..) {
                let _ = handle.join();
            }
        }
        if let Some(app) = self.app.as_mut() {
            app.release_window();
        }
        self.menu = None;
        self.budget_dialog = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_gpu_clears_menu_and_budget_dialog() {
        let mut scene = Myth2Scene::new();
        assert!(scene.release_gpu());
        assert!(scene.menu.is_none());
        assert!(scene.budget_dialog.is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn release_gpu_cancels_and_joins_in_flight_background_load() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let mut scene = Myth2Scene::new();
        let progress = Arc::new(crate::startup::LoadProgress::default());
        let worker_progress = progress.clone();
        let gpu_sentinel = Arc::new(());
        let worker_gpu = gpu_sentinel.clone();
        let entered = Arc::new(AtomicBool::new(false));
        let entered_w = entered.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _held_gpu = worker_gpu;
            entered_w.store(true, Ordering::Release);
            while !worker_progress.is_cancelled() {
                std::thread::sleep(Duration::from_millis(2));
            }
            let _ = tx;
        });
        while !entered.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let target = mandrake_session::GameStart {
            start: mandrake_session::LevelStart::NewGame,
            mesh: mandrake_common::FourCC(*b"le3e"),
            difficulty: 2,
            plugins: Vec::new(),
            veterans: Vec::new(),
            reset_rankings: false,
            film: None,
            restore: false,
            net: None,
        };
        scene.bg_load = Some(crate::app::shell_game::BackgroundLoad::with_handle(
            target,
            true,
            progress.clone(),
            rx,
            Some(handle),
        ));
        assert_eq!(Arc::strong_count(&gpu_sentinel), 2);
        assert!(scene.release_gpu());
        assert!(progress.is_cancelled());
        assert!(scene.bg_load.is_none());
        assert_eq!(
            Arc::strong_count(&gpu_sentinel),
            1,
            "worker holding GPU resources must exit before release_gpu returns"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn retire_background_slot_is_non_blocking_and_release_gpu_joins_retiring_loads() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let mut scene = Myth2Scene::new();
        let progress = Arc::new(crate::startup::LoadProgress::default());
        let worker_progress = progress.clone();
        let gpu_sentinel = Arc::new(());
        let worker_gpu = gpu_sentinel.clone();
        let entered = Arc::new(AtomicBool::new(false));
        let entered_w = entered.clone();
        let allow_exit = Arc::new(AtomicBool::new(false));
        let allow_exit_w = allow_exit.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _held_gpu = worker_gpu;
            entered_w.store(true, Ordering::Release);
            while !allow_exit_w.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(worker_progress.is_cancelled());
            let _ = tx;
        });
        while !entered.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let target = mandrake_session::GameStart {
            start: mandrake_session::LevelStart::NewGame,
            mesh: mandrake_common::FourCC(*b"87lb"),
            difficulty: 2,
            plugins: Vec::new(),
            veterans: Vec::new(),
            reset_rankings: false,
            film: None,
            restore: false,
            net: None,
        };
        scene.bg_load = Some(crate::app::shell_game::BackgroundLoad::with_handle(
            target,
            false,
            progress.clone(),
            rx,
            Some(handle),
        ));

        crate::app::shell_game::retire_background_slot(
            &mut scene.bg_load,
            &mut scene.retiring_loads,
        );
        assert!(progress.is_cancelled());
        assert!(scene.bg_load.is_none());
        assert_eq!(
            scene.retiring_loads.len(),
            1,
            "still-running load worker must retire asynchronously without blocking UI thread"
        );
        assert_eq!(Arc::strong_count(&gpu_sentinel), 2);

        let unblocker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            allow_exit.store(true, Ordering::Release);
        });
        assert!(scene.release_gpu());
        unblocker.join().unwrap();
        assert!(scene.retiring_loads.is_empty());
        assert_eq!(
            Arc::strong_count(&gpu_sentinel),
            1,
            "release_gpu must join all retired load workers before returning"
        );
    }
}
