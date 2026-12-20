use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use mandrake_common::FourCC;
use mandrake_m3_render::{M3GroundMarkerDraw, M3SelectionTeamKind, M3SelectionUnitDraw};
use mandrake_m3_sim::formations::{FormationDefinition, build_formation};
use mandrake_m3_sim::{
    M3CameraAction, M3GameOutcome, M3GameOutcomeKind, M3PlayerCommand, M3Sim, M3SimSnapshot,
};
use mandrake_rec::m3::{M3MonsterInitializer, M3Recording, M3SavedObserver, M3Thumbnail};
use mandrake_rec::saved_game::Snapshot;
use mandrake_view::camera::{Camera, CameraState, ObserverController, myth_observer};
use mandrake_view::model_surfaces::WorldFrame;
use tracing::warn;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::PhysicalKey;

use crate::app::cursor::CursorBitmap;
use crate::app::game_scene::{FrameScene, GameScene, SceneFrame};
use crate::app::shell::ShellHost;
use crate::args::Args;
use crate::audio_out::AudioLink;
use crate::camera_control::{CameraControl, FLAG_MOVE};
use crate::clock::Instant;
use crate::command_bar::{SELECTION_MODE_ATTACK_GROUND, SELECTION_MODE_SPECIAL};
use crate::controls::{self, ControlAction, Controls, HeldKeys, WheelState};
use crate::game_speed::GAME_SPEEDS;
use crate::m3_audio::{M3AudioPlayer, m3_listener};
use crate::m3_hud::{
    M3_POPUP_ACTION_HOLD_TICKS, M3CursorKind, M3HudAction, M3HudCursor, M3HudState, M3PopupTracker,
    M3ScreenFade, M3SubtitleTracker,
};
use crate::picking::{ray_terrain_intersection, unproject_cursor};
use crate::selection_input::SelectionMachine;
use crate::ui_scale::{UiFilter, UiScale, UiScaleMode};

use super::effects::{M3GroundMarkerKind, M3GroundMarkers, m3_marker_kind_for_slot};
use super::hud_sync::{
    END_CELEBRATION_TICKS, M3CasualtyTracker, M3EndGame, M3EntryFade, M3HudUnitsSyncCache,
    M3NotificationStrings, M3UnitNameEntry, compose_entry_fade, compute_script_fade,
    initial_m3_hud_state_for_team, load_m3_unit_names, selected_summary_from_snapshot,
    subtitle_tracker_from_snapshot, team_vitality_pct_from_snapshot,
};
use super::map::{
    M3Map, init_m3_sim_with_veterans, observer_limits, place_camera_at, start_camera,
    start_camera_for,
};
use super::picking::{
    M3MouseState, M3PickBoundsCache, facing_angle_between, monster_is_hidden_submerged_enemy,
    world_to_m3_fixed,
};
use super::ragdoll::{M3RagdollManager, RagdollStepStats};
use super::recording::M3LiveRecorder;
use super::scene::M3GpuScene;

use super::input::{
    M3RightOrbitDrag, M3SavedCameraPose, M3ScriptedCameraPan, M3SelectionPrompts, axes_nonzero,
    input_action_from_axes,
};

pub(super) const OBSERVER_TICK: Duration = Duration::from_micros(33_333);
pub(super) const OBSERVER_CATCH_UP: Duration = Duration::from_millis(250);
pub(super) const DEFAULT_SPEED_INDEX: usize = 5;

pub(super) fn catch_up_from(last_tick: Instant, now: Instant) -> Instant {
    match now.checked_sub(OBSERVER_CATCH_UP) {
        Some(earliest) if earliest > last_tick => earliest,
        _ => last_tick,
    }
}

pub(super) fn camera_alpha(since_tick: Duration) -> f32 {
    (since_tick.as_secs_f32() / OBSERVER_TICK.as_secs_f32()).clamp(0.0, 1.0)
}

pub(super) const M3_TARGET_HIGHLIGHT_TICKS: u8 = 7;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct M3TargetObjectHighlight {
    pub(super) object_index: i16,
    pub(super) object_identifier: i16,
    pub(super) remaining_ticks: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum M3OverlayRequest {
    Pause,
    Hints,
    Quicksave,
}

pub(super) struct M3FrameBudget {
    window: crate::app::frame_budget::WarmupWindow,
    last_frame: Option<Instant>,
    intervals_ms: Vec<f32>,
    frame_ms: Vec<f32>,
    submit_ms: Vec<f32>,
    present_ms: Vec<f32>,
    ragdoll_active_ms: Vec<f32>,
    ragdoll_asleep_ms: Vec<f32>,
    max_active: usize,
    max_sleeping: usize,
    reported: bool,
}

impl M3FrameBudget {
    fn new(duration_secs: f32) -> Self {
        Self {
            window: crate::app::frame_budget::WarmupWindow::new(duration_secs),
            last_frame: None,
            intervals_ms: Vec::new(),
            frame_ms: Vec::new(),
            submit_ms: Vec::new(),
            present_ms: Vec::new(),
            ragdoll_active_ms: Vec::new(),
            ragdoll_asleep_ms: Vec::new(),
            max_active: 0,
            max_sleeping: 0,
            reported: false,
        }
    }

    fn record(
        &mut self,
        now: Instant,
        frame_ms: f32,
        ragdoll_stats: Option<RagdollStepStats>,
    ) -> bool {
        let interval_ms = self
            .last_frame
            .map(|last| now.saturating_duration_since(last).as_secs_f32() * 1e3);
        self.last_frame = Some(now);
        let step = self.window.step(now);
        if matches!(step, crate::app::frame_budget::WarmupStep::WarmingUp) {
            return false;
        }
        if let Some(interval) = interval_ms {
            self.intervals_ms.push(interval);
        }
        self.frame_ms.push(frame_ms);
        if let Some(stats) = ragdoll_stats {
            self.max_active = self.max_active.max(stats.active_count);
            self.max_sleeping = self.max_sleeping.max(stats.sleeping_count);
            if stats.active_count > 0 {
                self.ragdoll_active_ms.push(stats.step_ms as f32);
            } else if stats.sleeping_count > 0 {
                self.ragdoll_asleep_ms.push(stats.step_ms as f32);
            }
        }
        if matches!(step, crate::app::frame_budget::WarmupStep::Done) {
            if !self.reported {
                self.reported = true;
                self.print_report();
            }
            return true;
        }
        false
    }

    fn record_submit(&mut self, submit_ms: f32, present_ms: f32) {
        if self.window.is_measuring() && !self.reported {
            self.submit_ms.push(submit_ms);
            self.present_ms.push(present_ms);
        }
    }

    fn print_report(&self) {
        use crate::app::frame_budget::{
            BUDGET_MS, count_over_budget, format_row_with_median, summarize,
        };
        let n = self.intervals_ms.len();
        let secs: f32 = self.intervals_ms.iter().sum::<f32>() / 1e3;
        println!(
            "frame-budget (M3): {} frames in {secs:.1} s, {:.1} fps",
            self.frame_ms.len(),
            self.frame_ms.len() as f32 / secs.max(0.001),
        );
        println!(
            "{:<34} {:>8} {:>8} {:>8} {:>8}",
            "part, ms", "median", "avg", "p99", "max"
        );
        println!(
            "{}",
            format_row_with_median("whole frame (interval)", &self.intervals_ms)
        );
        println!(
            "frames over {BUDGET_MS} ms: {} of {n}",
            count_over_budget(&self.intervals_ms),
        );
        println!("{}", format_row_with_median("cpu frame", &self.frame_ms));
        if !self.submit_ms.is_empty() {
            println!(
                "{}",
                format_row_with_median("cpu submit (shell)", &self.submit_ms)
            );
            println!(
                "{}",
                format_row_with_median("cpu present (shell)", &self.present_ms)
            );
        }
        if !self.ragdoll_active_ms.is_empty() || !self.ragdoll_asleep_ms.is_empty() {
            let a = summarize(&self.ragdoll_active_ms);
            let s = summarize(&self.ragdoll_asleep_ms);
            println!(
                "m3 ragdolls (max active {}, max asleep {}): active ({} samples) median {:.4} ms, avg {:.4} ms, p99 {:.4} ms, max {:.4} ms; asleep ({} samples) median {:.4} ms, avg {:.4} ms, max {:.4} ms",
                self.max_active,
                self.max_sleeping,
                self.ragdoll_active_ms.len(),
                a.median,
                a.avg,
                a.p99,
                a.max,
                self.ragdoll_asleep_ms.len(),
                s.median,
                s.avg,
                s.max,
            );
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum M3SceneJumpReset {
    ForwardVfx,
    RewindAll,
}

pub(super) struct M3WindowApp {
    pub(super) args: Args,
    pub(super) map: M3Map,
    pub(super) sim: Option<M3Sim>,
    pub(super) net: Option<Box<super::net::M3NetWindow>>,
    pub(super) net_sim_step_at: Option<Instant>,
    pub(super) chat_input: Option<(bool, String)>,
    pub(super) is_replay: bool,
    pub(super) replay_theater:
        Option<crate::replay_hud::ReplayTheater<mandrake_m3_sim::M3SimCheckpoint>>,
    pub(super) replay_tracker: super::replay_theater::M3ReplayTracker,
    pub(super) pending_scene_jump_reset: Option<M3SceneJumpReset>,
    pub(super) recording: Option<M3LiveRecorder>,
    pub(super) managed_by_menus: bool,
    pub(super) pending_menu_overlay: Option<M3OverlayRequest>,
    pub(super) prev_snapshot: Option<M3SimSnapshot>,
    pub(super) latest_snapshot: Option<M3SimSnapshot>,
    pub(super) snapshot_rev: u64,
    pub(super) render_alpha: f32,
    pub(super) pending_blood_marks: Vec<mandrake_m3_sim::M3BloodMark>,
    pub(super) pending_ground_stains: Vec<mandrake_m3_sim::M3GroundStain>,
    pub(super) audio: M3AudioPlayer,
    pub(super) audio_link: Option<AudioLink>,
    pub(super) volume_adjust: crate::audio_out::VolumeAdjuster,
    pub(super) controls: Controls,
    pub(super) keys: HeldKeys,
    pub(super) caps_lock_key: crate::interface_state::CapsLockKey,
    pub(super) wheel: WheelState,
    pub(super) wheel_notches: crate::app::input::WheelNotches,
    pub(super) mouse: Option<(f32, f32)>,
    pub(super) mouse_input: M3MouseState,
    pub(super) middle_drag_last: Option<(f32, f32)>,
    pub(super) right_orbit_drag: Option<M3RightOrbitDrag>,
    pub(super) pending_waypoints: Vec<(i32, i32)>,
    pub(super) hud_left_down: bool,
    pub(super) pending_clear_selection: bool,
    pub(super) selection_machine: SelectionMachine,
    pub(super) size: (u32, u32),
    pub(super) ui: UiScale,
    pub(super) ui_filter: Option<UiFilter>,
    pub(super) camera: Camera,
    pub(super) camera_before: CameraState,
    pub(super) render_camera: Camera,
    pub(super) observer: ObserverController,
    pub(super) camera_control: CameraControl,
    pub(super) scripted_camera_pan: Option<M3ScriptedCameraPan>,
    pub(super) saved_camera_pose: Option<M3SavedCameraPose>,
    pub(super) last_applied_camera_seq: Option<u32>,
    pub(super) last_applied_camera_hint_tick: Option<u32>,
    pub(super) ground_markers: M3GroundMarkers,
    pub(super) ground_markers_scratch: Vec<M3GroundMarkerDraw>,
    pub(super) target_object_highlight: Option<M3TargetObjectHighlight>,
    pub(super) marker_tick: u32,
    pub(super) last_voice_tick: Option<u32>,
    pub(super) last_tick: Instant,
    pub(super) machine_clock: Instant,
    pub(super) fps: crate::hud::FpsDisplay,
    pub(super) sim_tick: u32,
    pub(super) speed_index: usize,
    pub(super) speed_accum: i32,
    pub(super) selected_unit_ids: Vec<i16>,
    pub(super) selected_set_scratch: std::collections::HashSet<i16>,
    pub(super) selectable_ids_scratch: std::collections::HashSet<i16>,
    pub(super) hovered_monster_id: Option<i16>,
    pub(super) control_groups: [Vec<i16>; 10],
    pub(super) unit_set_recording: bool,
    pub(super) active_formation: i16,
    pub(super) last_formation_press: Option<(i16, u32)>,
    pub(super) entry_fade: Option<M3EntryFade>,
    pub(super) end_game: Option<M3EndGame>,
    pub(super) subtitle_tracker: M3SubtitleTracker,
    pub(super) display_chat: crate::hud::DisplayChat,
    pub(super) dialogue_history_pinned: bool,
    pub(super) popup_tracker: M3PopupTracker,
    pub(super) notification_strings: M3NotificationStrings,
    pub(super) selection_prompts: M3SelectionPrompts,
    pub(super) casualty_tracker: M3CasualtyTracker,
    pub(super) last_unit_trading_applied: bool,
    pub(super) unit_names: HashMap<FourCC, M3UnitNameEntry>,
    pub(super) pick_bounds: M3PickBoundsCache,
    pub(super) hud_state: M3HudState,
    pub(super) hud_units_cache: M3HudUnitsSyncCache,
    pub(super) window: Option<std::sync::Arc<winit::window::Window>>,
    pub(super) focused: bool,
    pub(super) has_custom_cursor: bool,
    pub(super) os_cursor_hidden: bool,
    pub(super) suppress_hud_cursor: bool,
    pub(super) scene: Option<M3GpuScene>,
    pub(super) ragdolls: Option<M3RagdollManager>,
    pub(super) last_ragdoll_frame: Instant,
    pub(super) frame_budget: Option<M3FrameBudget>,
    pub(super) depth: Option<((u32, u32), wgpu::TextureView)>,
    pub(super) scene_scale: Option<mandrake_render::SceneScaleTarget>,
    pub(super) exit: bool,
    pub(super) dev_console: crate::dev_console::DevConsole,
    pub(super) frame_timing: crate::dev_console::FrameTimingTracker,
    pub(super) fps_cap_override: Option<crate::app::fps_cap::FpsCap>,
    pub(super) ui_zoom_override: Option<u16>,
    pub(super) ao_config: mandrake_render::GtaoConfig,
    pub(super) pending_enhanced_fire: Option<bool>,
    pub(super) winit_modifiers: winit::keyboard::ModifiersState,
    #[cfg(test)]
    pub(super) dispatched_commands: Vec<M3PlayerCommand>,
    #[cfg(test)]
    pub(super) emitted_voice_events: Vec<mandrake_m3_sim::M3SoundEvent>,
    #[cfg(test)]
    pub(super) emitted_narrator_sounds: Vec<(u32, usize, FourCC)>,
}

impl M3WindowApp {
    pub(super) fn new(
        args: Args,
        map: M3Map,
        controls: Controls,
        audio_link: Option<AudioLink>,
        ui_filter: Option<UiFilter>,
    ) -> Self {
        Self::new_with_veterans(args, map, controls, audio_link, ui_filter, &[])
    }

    pub(super) fn new_with_veterans(
        args: Args,
        map: M3Map,
        controls: Controls,
        audio_link: Option<AudioLink>,
        ui_filter: Option<UiFilter>,
        veterans: &[M3MonsterInitializer],
    ) -> Self {
        let cli_camera_override = args.observer.is_some()
            || args.target_x.is_some()
            || args.target_z.is_some()
            || args.zoom.is_some()
            || args.yaw.is_some()
            || args.pitch.is_some();
        let mut camera = start_camera(&map, &args);
        let mut observer = ObserverController::from_camera(&camera);
        if !cli_camera_override {
            observer.origin[1] = myth_observer::START_HEIGHT;
        }
        observer.constants = crate::start_camera::load_observer_physics_constants(&map.archive);
        observer.min_zoom = myth_observer::MIN_ZOOM_STANDARD;
        let mut camera_control = CameraControl::new_for_map(0, false);
        camera_control.limits = Some(observer_limits(&map.mesh));
        place_camera_at(&map.mesh.mesh, &observer, &mut camera);
        let camera_before = camera.current_state();
        let render_camera = camera.clone();
        let size = (args.width, args.height);
        let ui = UiScale::new(args.ui_scale.unwrap_or_default(), size.0, size.1);

        let (mut sim, is_replay) = init_m3_sim_with_veterans(&map, &args, false, veterans);
        let mut ragdolls = args.m3_ragdolls_enabled().then(M3RagdollManager::new);
        let frame_budget = args.frame_budget.map(M3FrameBudget::new);
        if let Some(from_tick) = args.frame_budget_tick
            && let Some(s) = sim.as_mut()
        {
            while s.tick < from_tick {
                if s.step().is_err() {
                    break;
                }
                if let Some(rm) = ragdolls.as_mut() {
                    let deaths = s.drain_death_events();
                    if !deaths.is_empty() {
                        rm.push_death_events(&deaths);
                    }
                    let explosions = s.drain_explosion_events();
                    if !explosions.is_empty() {
                        rm.push_explosion_events(&explosions);
                    }
                    if rm.has_pending_or_active() {
                        rm.sync_and_step_from_sim(&map.archive, &map.mesh, s, 1.0 / 30.0);
                    }
                } else {
                    let _ = s.drain_death_events();
                    let _ = s.drain_explosion_events();
                }
            }
            if let Some(rm) = ragdolls.as_mut() {
                rm.sync_and_step_from_sim(&map.archive, &map.mesh, s, 0.0);
            }
        }
        let recording = if !is_replay {
            sim.as_ref().and_then(|s| M3LiveRecorder::new_solo(s, None))
        } else {
            None
        };
        let replay_theater = if is_replay {
            sim.as_ref()
                .map(super::replay_theater::new_m3_replay_theater)
        } else {
            None
        };
        let sim_tick = sim.as_ref().map_or(0, |s| s.tick);
        let latest_snapshot = sim.as_ref().map(M3Sim::snapshot);
        let subtitle_tracker = latest_snapshot
            .as_ref()
            .map(|s| subtitle_tracker_from_snapshot(&map.archive, s))
            .unwrap_or_default();
        let local_team = sim.as_ref().map_or(0, M3Sim::local_player_team);
        let is_mp = sim.as_ref().is_some_and(M3Sim::is_network_game);
        let alliances = sim.as_ref().map_or([0; 16], |s| s.data.alliances);
        let mut casualty_tracker = M3CasualtyTracker::default();
        if let Some(snap) = latest_snapshot.as_ref() {
            casualty_tracker.observe_snapshot(snap, local_team);
        }
        let unit_names = load_m3_unit_names(&map.archive);
        let notification_strings = M3NotificationStrings::from_archive(&map.archive);
        let selection_prompts = M3SelectionPrompts::from_archive(&map.archive);
        let mut hud_state = initial_m3_hud_state_for_team(
            &map,
            latest_snapshot.as_ref(),
            local_team,
            is_mp,
            alliances,
        );
        hud_state.status_bar_visible = is_replay;
        let audio = M3AudioPlayer::new_with_config(
            audio_link.as_ref().map(|l| l.audio.clone()),
            &map.archive,
            &map.mesh,
            &map.game_dir,
            args.sound_3d_enabled(),
            args.reverb_mode(),
        );
        let mut selection_machine = SelectionMachine::default();
        selection_machine.modern_mouse_controls = controls.options.modern_mouse_controls;
        selection_machine.left_drag_bands = controls.options.left_click_doesnt_gesture;
        selection_machine.right_click =
            crate::app::input::right_click_mode(controls.options.right_click);
        let has_custom_cursor = CursorBitmap::m3_default_from_archive(&map.archive).is_some();
        let mut caps_lock_key = crate::interface_state::CapsLockKey::default();
        if args.caps_lock {
            caps_lock_key.press();
        }
        let ao_config = mandrake_render::GtaoConfig::with_quality(args.ao_quality());
        let mut app = Self {
            args,
            map,
            sim,
            net: None,
            net_sim_step_at: None,
            chat_input: None,
            is_replay,
            replay_theater,
            replay_tracker: super::replay_theater::M3ReplayTracker::default(),
            pending_scene_jump_reset: None,
            recording,
            managed_by_menus: false,
            pending_menu_overlay: None,
            prev_snapshot: None,
            latest_snapshot,
            snapshot_rev: 1,
            render_alpha: 1.0,
            pending_blood_marks: Vec::new(),
            pending_ground_stains: Vec::new(),
            audio,
            audio_link,
            volume_adjust: crate::audio_out::VolumeAdjuster::default(),
            controls,
            keys: HeldKeys::default(),
            caps_lock_key,
            wheel: WheelState::default(),
            wheel_notches: crate::app::input::WheelNotches::default(),
            mouse: None,
            mouse_input: M3MouseState::default(),
            middle_drag_last: None,
            right_orbit_drag: None,
            pending_waypoints: Vec::new(),
            hud_left_down: false,
            pending_clear_selection: false,
            selection_machine,
            size,
            ui,
            ui_filter,
            camera,
            camera_before,
            render_camera,
            observer,
            camera_control,
            scripted_camera_pan: None,
            saved_camera_pose: None,
            last_applied_camera_seq: None,
            last_applied_camera_hint_tick: None,
            ground_markers: M3GroundMarkers::default(),
            ground_markers_scratch: Vec::new(),
            target_object_highlight: None,
            marker_tick: 0,
            last_voice_tick: None,
            last_tick: Instant::now(),
            machine_clock: Instant::now(),
            fps: crate::hud::FpsDisplay::default(),
            sim_tick,
            speed_index: DEFAULT_SPEED_INDEX,
            speed_accum: 0,
            selected_unit_ids: Vec::new(),
            selected_set_scratch: std::collections::HashSet::new(),
            selectable_ids_scratch: std::collections::HashSet::new(),
            hovered_monster_id: None,
            control_groups: std::array::from_fn(|_| Vec::new()),
            unit_set_recording: false,
            active_formation: 0,
            last_formation_press: None,
            entry_fade: None,
            end_game: None,
            subtitle_tracker,
            display_chat: crate::hud::DisplayChat::default(),
            dialogue_history_pinned: false,
            popup_tracker: M3PopupTracker::default(),
            notification_strings,
            selection_prompts,
            casualty_tracker,
            last_unit_trading_applied: false,
            unit_names,
            pick_bounds: M3PickBoundsCache::default(),
            hud_state,
            hud_units_cache: M3HudUnitsSyncCache::default(),
            window: None,
            focused: true,
            has_custom_cursor,
            os_cursor_hidden: false,
            suppress_hud_cursor: false,
            scene: None,
            ragdolls,
            last_ragdoll_frame: Instant::now(),
            frame_budget,
            depth: None,
            scene_scale: None,
            exit: false,
            dev_console: crate::dev_console::DevConsole::new(),
            frame_timing: crate::dev_console::FrameTimingTracker::default(),
            fps_cap_override: None,
            ui_zoom_override: None,
            ao_config,
            pending_enhanced_fire: None,
            winit_modifiers: winit::keyboard::ModifiersState::empty(),
            #[cfg(test)]
            dispatched_commands: Vec::new(),
            #[cfg(test)]
            emitted_voice_events: Vec::new(),
            #[cfg(test)]
            emitted_narrator_sounds: Vec::new(),
        };
        if let Some(sim) = app.sim.as_mut() {
            sim.set_overhead_map_visible(app.hud_state.overhead_map_visible);
        }
        if !cli_camera_override {
            app.sync_camera_hint();
        }
        app.reseed_m3_alive_monsters();
        app.sync_dev_console_initial();
        if app.args.console_open {
            app.dev_console.open();
        }
        let difficulty = app.sim.as_ref().map(|s| s.difficulty);
        crate::crash_report::enter_map(
            "myth3",
            if app.is_replay { "film_replay" } else { "solo" },
            &app.map.mesh_name,
            app.map.mesh.mesh.mesh_id.as_str(),
            difficulty,
            Some(f32::from(GAME_SPEEDS[app.speed_index]) / 256.0),
            app.hud_state.paused,
            &[],
        );
        app
    }

    pub(super) fn new_network(
        args: Args,
        map: M3Map,
        sim: M3Sim,
        net: Box<super::net::M3NetWindow>,
        controls: Controls,
        audio_link: Option<AudioLink>,
        ui_filter: Option<UiFilter>,
    ) -> Self {
        let cli_camera_override = args.observer.is_some()
            || args.target_x.is_some()
            || args.target_z.is_some()
            || args.zoom.is_some()
            || args.yaw.is_some()
            || args.pitch.is_some();
        let local_team = sim.local_player_team();
        let mut camera = start_camera_for(&map, &args, 1, local_team.max(0));
        let mut observer = ObserverController::from_camera(&camera);
        if !cli_camera_override {
            observer.origin[1] = myth_observer::START_HEIGHT;
        }
        observer.constants = crate::start_camera::load_observer_physics_constants(&map.archive);
        observer.min_zoom = myth_observer::MIN_ZOOM_STANDARD;
        let mut camera_control = CameraControl::new_for_map(0, false);
        camera_control.limits = Some(observer_limits(&map.mesh));
        place_camera_at(&map.mesh.mesh, &observer, &mut camera);
        let camera_before = camera.current_state();
        let render_camera = camera.clone();
        let size = (args.width, args.height);
        let ui = UiScale::new(args.ui_scale.unwrap_or_default(), size.0, size.1);

        let ragdolls = args.m3_ragdolls_enabled().then(M3RagdollManager::new);
        let frame_budget = args.frame_budget.map(M3FrameBudget::new);
        let sim_tick = sim.tick;
        let latest_snapshot = Some(sim.snapshot());
        let subtitle_tracker = latest_snapshot
            .as_ref()
            .map(|s| subtitle_tracker_from_snapshot(&map.archive, s))
            .unwrap_or_default();
        let mut casualty_tracker = M3CasualtyTracker::default();
        if let Some(snap) = latest_snapshot.as_ref() {
            casualty_tracker.observe_snapshot(snap, local_team);
        }
        let unit_names = load_m3_unit_names(&map.archive);
        let notification_strings = M3NotificationStrings::from_archive(&map.archive);
        let selection_prompts = M3SelectionPrompts::from_archive(&map.archive);
        let mut hud_state = initial_m3_hud_state_for_team(
            &map,
            latest_snapshot.as_ref(),
            local_team,
            sim.is_network_game(),
            sim.data.alliances,
        );
        hud_state.status_bar_visible = false;
        if let Some(player) = usize::try_from(net.play.header.local_player)
            .ok()
            .and_then(|i| net.play.header.players.get(i))
        {
            if !player.team_name.is_empty() {
                hud_state.team_name = player.team_name.clone();
            } else if !player.name.is_empty() {
                hud_state.team_name = player.name.clone();
            }
        }
        let audio = M3AudioPlayer::new_with_config(
            audio_link.as_ref().map(|l| l.audio.clone()),
            &map.archive,
            &map.mesh,
            &map.game_dir,
            args.sound_3d_enabled(),
            args.reverb_mode(),
        );
        let mut selection_machine = SelectionMachine::default();
        selection_machine.modern_mouse_controls = controls.options.modern_mouse_controls;
        selection_machine.left_drag_bands = controls.options.left_click_doesnt_gesture;
        selection_machine.right_click =
            crate::app::input::right_click_mode(controls.options.right_click);
        let has_custom_cursor = CursorBitmap::m3_default_from_archive(&map.archive).is_some();
        let mut caps_lock_key = crate::interface_state::CapsLockKey::default();
        if args.caps_lock {
            caps_lock_key.press();
        }
        let difficulty = sim.difficulty;
        let ao_config = mandrake_render::GtaoConfig::with_quality(args.ao_quality());
        let mut app = Self {
            args,
            map,
            sim: Some(sim),
            net: Some(net),
            net_sim_step_at: None,
            chat_input: None,
            is_replay: false,
            replay_theater: None,
            replay_tracker: super::replay_theater::M3ReplayTracker::default(),
            pending_scene_jump_reset: None,
            recording: None,
            managed_by_menus: false,
            pending_menu_overlay: None,
            prev_snapshot: None,
            latest_snapshot,
            snapshot_rev: 1,
            render_alpha: 1.0,
            pending_blood_marks: Vec::new(),
            pending_ground_stains: Vec::new(),
            audio,
            audio_link,
            volume_adjust: crate::audio_out::VolumeAdjuster::default(),
            controls,
            keys: HeldKeys::default(),
            caps_lock_key,
            wheel: WheelState::default(),
            wheel_notches: crate::app::input::WheelNotches::default(),
            mouse: None,
            mouse_input: M3MouseState::default(),
            middle_drag_last: None,
            right_orbit_drag: None,
            pending_waypoints: Vec::new(),
            hud_left_down: false,
            pending_clear_selection: false,
            selection_machine,
            size,
            ui,
            ui_filter,
            camera,
            camera_before,
            render_camera,
            observer,
            camera_control,
            scripted_camera_pan: None,
            saved_camera_pose: None,
            last_applied_camera_seq: None,
            last_applied_camera_hint_tick: None,
            ground_markers: M3GroundMarkers::default(),
            ground_markers_scratch: Vec::new(),
            target_object_highlight: None,
            marker_tick: 0,
            last_voice_tick: None,
            last_tick: Instant::now(),
            machine_clock: Instant::now(),
            fps: crate::hud::FpsDisplay::default(),
            sim_tick,
            speed_index: DEFAULT_SPEED_INDEX,
            speed_accum: 0,
            selected_unit_ids: Vec::new(),
            selected_set_scratch: std::collections::HashSet::new(),
            selectable_ids_scratch: std::collections::HashSet::new(),
            hovered_monster_id: None,
            control_groups: std::array::from_fn(|_| Vec::new()),
            unit_set_recording: false,
            active_formation: 0,
            last_formation_press: None,
            entry_fade: None,
            end_game: None,
            subtitle_tracker,
            display_chat: crate::hud::DisplayChat::default(),
            dialogue_history_pinned: false,
            popup_tracker: M3PopupTracker::default(),
            notification_strings,
            selection_prompts,
            casualty_tracker,
            last_unit_trading_applied: false,
            unit_names,
            pick_bounds: M3PickBoundsCache::default(),
            hud_state,
            hud_units_cache: M3HudUnitsSyncCache::default(),
            window: None,
            focused: true,
            has_custom_cursor,
            os_cursor_hidden: false,
            suppress_hud_cursor: false,
            scene: None,
            ragdolls,
            last_ragdoll_frame: Instant::now(),
            frame_budget,
            depth: None,
            scene_scale: None,
            exit: false,
            dev_console: crate::dev_console::DevConsole::new(),
            frame_timing: crate::dev_console::FrameTimingTracker::default(),
            fps_cap_override: None,
            ui_zoom_override: None,
            ao_config,
            pending_enhanced_fire: None,
            winit_modifiers: winit::keyboard::ModifiersState::empty(),
            #[cfg(test)]
            dispatched_commands: Vec::new(),
            #[cfg(test)]
            emitted_voice_events: Vec::new(),
            #[cfg(test)]
            emitted_narrator_sounds: Vec::new(),
        };
        if let Some(sim) = app.sim.as_mut() {
            sim.set_overhead_map_visible(app.hud_state.overhead_map_visible);
        }
        if !cli_camera_override {
            app.sync_camera_hint();
        }
        app.reseed_m3_alive_monsters();
        app.sync_dev_console_initial();
        if app.args.console_open {
            app.dev_console.open();
        }
        crate::crash_report::enter_map(
            "myth3",
            "network",
            &app.map.mesh_name,
            app.map.mesh.mesh.mesh_id.as_str(),
            Some(difficulty),
            Some(f32::from(GAME_SPEEDS[app.speed_index]) / 256.0),
            false,
            &[],
        );
        app
    }

    pub(super) fn local_team_index(&self) -> i16 {
        self.sim.as_ref().map_or(0, M3Sim::local_player_team)
    }

    pub(super) fn is_network_game(&self) -> bool {
        self.net.is_some()
    }

    pub(super) fn sync_fps_text(&mut self) {
        let mut buf = [0u8; 32];
        self.hud_state.fps_text = self
            .fps
            .write_text(&mut buf)
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned());
    }

    pub(super) fn show_popup(
        &mut self,
        title: impl Into<String>,
        value: Option<String>,
        hold_ticks: u32,
    ) {
        self.popup_tracker
            .push(self.marker_tick, title, value, hold_ticks);
        self.hud_state.popup = self.popup_tracker.current(self.marker_tick);
    }

    pub(super) fn notify_quicksave(&mut self, succeeded: bool) {
        let (title, value) = self.notification_strings.quicksave_notification(succeeded);
        self.show_popup(title, Some(value), M3_POPUP_ACTION_HOLD_TICKS);
    }

    pub(super) fn notify_screenshot_saved(&mut self) {
        let (title, value) = self.notification_strings.screenshot_notification();
        self.show_popup(title, value, M3_POPUP_ACTION_HOLD_TICKS);
    }

    pub(super) fn toggle_fps_display(&mut self) {
        self.fps.toggle();
        self.sync_fps_text();
        let (title, value) = self
            .notification_strings
            .fps_notification(self.hud_state.fps_text.is_some());
        self.show_popup(title, Some(value), M3_POPUP_ACTION_HOLD_TICKS);
    }

    pub(super) fn apply_camera_action(&mut self, action: M3CameraAction) {
        if !self.is_replay {
            self.camera_control.flags = action.control_flags;
            if let Some(keep) = action.keep_control {
                self.camera_control.keep_control = keep;
            }
            if action.control_flags == 0 {
                self.camera_control.keep_control = false;
                self.scripted_camera_pan = None;
            } else if (action.control_flags & FLAG_MOVE) == 0 {
                self.scripted_camera_pan = None;
            }
            if let Some(mv) = action.movement {
                if mv.save_current {
                    self.saved_camera_pose = Some(M3SavedCameraPose {
                        origin_xz: [self.observer.origin[0], self.observer.origin[2]],
                        yaw: self.observer.yaw,
                        zoom: self.observer.zoom,
                    });
                }
                self.scripted_camera_pan = Some(M3ScriptedCameraPan::from_move(
                    &self.map.mesh.mesh,
                    &self.observer,
                    mv,
                    self.saved_camera_pose,
                    self.camera_control.limits.as_ref(),
                ));
            }
        }
        if let Some(shake) = action.shake {
            self.camera_control.set_observer_shaking(
                -1,
                shake.intensity,
                shake.duration_ticks,
                action.tick as i32,
            );
        }
    }

    pub(super) fn apply_camera_shake(&mut self) {
        if !self.camera_control.shake.active {
            return;
        }
        let frame = WorldFrame {
            half_width: f32::from(self.map.mesh.mesh.cell_width) * 0.5,
            half_height: f32::from(self.map.mesh.mesh.cell_height) * 0.5,
        };
        crate::camera_control::shake_camera(
            &mut self.camera_control,
            &mut self.render_camera,
            frame,
            self.sim_tick as i32,
        );
    }

    pub(super) fn sync_camera_hint(&mut self) {
        let Some(snapshot) = self.latest_snapshot.as_ref() else {
            return;
        };
        let actions: Vec<M3CameraAction> = snapshot
            .camera_actions
            .iter()
            .copied()
            .filter(|a| self.last_applied_camera_seq.is_none_or(|last| a.seq > last))
            .collect();
        let meef_shakes: Vec<(i16, u32)> = snapshot
            .mesh_effects
            .iter()
            .filter(|m| m.camera_shake >= 0 && m.time <= 1)
            .filter(|m| {
                m.time == 0
                    || !self.prev_snapshot.as_ref().is_some_and(|prev| {
                        prev.mesh_effects.iter().any(|pm| {
                            pm.def_tag == m.def_tag
                                && pm.center_cell_x == m.center_cell_x
                                && pm.center_cell_y == m.center_cell_y
                                && pm.time == 0
                        })
                    })
            })
            .map(|m| (m.camera_shake, snapshot.tick))
            .collect();
        let fallback_hint = if snapshot.camera_actions.is_empty() {
            snapshot.camera_hint
        } else {
            None
        };

        for (mode, tick) in meef_shakes {
            self.camera_control
                .set_observer_shaking(mode, -1, -1, tick as i32);
        }

        if !actions.is_empty() {
            for action in actions {
                self.last_applied_camera_seq = Some(action.seq);
                self.last_applied_camera_hint_tick = Some(action.tick);
                self.apply_camera_action(action);
            }
            return;
        }

        let Some(hint) = fallback_hint else {
            return;
        };
        if self.last_applied_camera_hint_tick == Some(hint.tick) {
            return;
        }
        self.last_applied_camera_hint_tick = Some(hint.tick);
        self.scripted_camera_pan = Some(M3ScriptedCameraPan::from_hint(
            &self.map.mesh.mesh,
            &self.observer,
            hint,
            self.camera_control.limits.as_ref(),
        ));
    }

    pub(super) fn formation_def(&self) -> FormationDefinition {
        self.sim
            .as_ref()
            .map(|sim| sim.data.formation_def)
            .unwrap_or(FormationDefinition::STATIC_DEFAULT)
    }

    pub(super) fn start_target_object_highlight(
        &mut self,
        object_index: i16,
        object_identifier: i16,
    ) {
        self.target_object_highlight = Some(M3TargetObjectHighlight {
            object_index,
            object_identifier,
            remaining_ticks: M3_TARGET_HIGHLIGHT_TICKS,
        });
    }

    pub(super) fn tick_target_object_highlight(&mut self) {
        if let Some(hl) = self.target_object_highlight.as_mut() {
            hl.remaining_ticks = hl.remaining_ticks.saturating_sub(1);
            if hl.remaining_ticks == 0 {
                self.target_object_highlight = None;
            }
        }
    }

    pub(super) fn show_all_status_bars(&self) -> bool {
        self.caps_lock_key.is_down()
            && matches!(
                self.controls.options.caps_lock,
                controls::CapsLock::SelectionBoxes | controls::CapsLock::HealthBars
            )
    }

    pub(super) fn active_target_object_ring(&self) -> Option<M3SelectionUnitDraw> {
        let hl = self.target_object_highlight?;
        if hl.remaining_ticks == 0 {
            return None;
        }
        let sim = self.sim.as_ref()?;
        let obj_idx = usize::try_from(hl.object_index).ok()?;
        let obj = sim.objects.get(obj_idx)?;
        if (obj.flags & mandrake_m3_sim::physics::OBJ_FLAG_INACTIVE) != 0
            || obj.identifier != hl.object_identifier
        {
            return None;
        }
        let selectable = obj
            .object_tag
            .and_then(|tag| sim.data.object_defs.get(&tag))
            .is_some_and(|def| (def.flags & 1) != 0);
        if !selectable {
            return None;
        }
        let radius_cells = if obj.is_skeletal && obj.col_radius > 0 {
            f32::from(obj.col_radius) / 512.0
        } else {
            (f32::from(obj.radius.max(0)) / 512.0) * 3.0
        }
        .max(0.25);
        Some(M3SelectionUnitDraw {
            cell_xy: [obj.x as f32 / 512.0, obj.y as f32 / 512.0],
            radius_cells,
            height_cells: 0.0,
            team_kind: M3SelectionTeamKind::UncontrollableAlly,
            selected: true,
            hovered: false,
            show_status_bars: false,
            submerged: false,
            health_fraction: None,
            mana_fraction: None,
        })
    }

    pub(super) fn spawn_move_ground_markers(
        &mut self,
        unit_ids: &[i16],
        point: (i32, i32),
        formation: i16,
        facing: Option<u16>,
    ) {
        if unit_ids.is_empty() {
            return;
        }
        let resolved_facing = facing.unwrap_or_else(|| {
            self.selection_centroid()
                .map_or(0, |c| facing_angle_between(c, point))
        });
        let def = self.formation_def();
        let slots = build_formation(
            &def,
            formation,
            point,
            resolved_facing,
            unit_ids.len() as i32,
        );
        let (mesh, impassable_mask) = match self.sim.as_ref() {
            Some(sim) => (&sim.data.mesh.mesh, sim.selection_impassable_mask(unit_ids)),
            None => (&self.map.mesh.mesh, 0),
        };
        self.ground_markers.clear_timed();
        for ((sx, sy), _) in slots {
            let kind = m3_marker_kind_for_slot(
                mesh,
                sx,
                sy,
                impassable_mask,
                M3GroundMarkerKind::Destination,
            );
            self.ground_markers
                .spawn_timed(kind, [sx, sy], self.marker_tick);
        }
    }

    pub(super) fn spawn_attack_ground_marker(&mut self, fixed_pos: [i32; 3]) {
        self.ground_markers.clear_timed();
        self.ground_markers.spawn_timed(
            M3GroundMarkerKind::Attack,
            [fixed_pos[0], fixed_pos[1]],
            self.marker_tick,
        );
    }

    pub(super) fn update_gesture_preview_markers(&mut self, unit_ids: &[i16]) {
        let Some((p0, p1)) = self.selection_machine.held_gesture() else {
            self.ground_markers.clear_preview();
            return;
        };
        if unit_ids.is_empty() {
            self.ground_markers.clear_preview();
            return;
        }
        let unproject_fixed = |p: (i16, i16)| -> Option<(i32, i32)> {
            let (origin, dir) = unproject_cursor(
                f32::from(p.0),
                f32::from(p.1),
                self.size.0,
                self.size.1,
                &self.render_camera,
            );
            let hit = ray_terrain_intersection(origin, dir, &self.map.mesh.mesh)?;
            Some(world_to_m3_fixed(&self.map.mesh.mesh, hit))
        };
        let Some(start_fixed) = unproject_fixed(p0) else {
            self.ground_markers.clear_preview();
            return;
        };
        let facing = unproject_fixed(p1)
            .map(|end_fixed| facing_angle_between(start_fixed, end_fixed))
            .unwrap_or(0);
        let def = self.formation_def();
        let slots = build_formation(
            &def,
            self.active_formation,
            start_fixed,
            facing,
            unit_ids.len() as i32,
        );
        let (mesh, impassable_mask) = match self.sim.as_ref() {
            Some(sim) => (&sim.data.mesh.mesh, sim.selection_impassable_mask(unit_ids)),
            None => (&self.map.mesh.mesh, 0),
        };
        let preview = slots
            .into_iter()
            .map(|((sx, sy), _)| {
                let kind = m3_marker_kind_for_slot(
                    mesh,
                    sx,
                    sy,
                    impassable_mask,
                    M3GroundMarkerKind::Waypoint,
                );
                (kind, [sx, sy])
            })
            .collect();
        self.ground_markers.set_preview(preview);
    }

    pub(super) fn sound_listener(&self) -> mandrake_audio::sound_manager::SoundListener {
        m3_listener(&self.map.mesh.mesh, &self.camera)
    }

    pub(super) fn emit_unit_voice(&mut self, unit_ids: &[i16], sound_type: i8) {
        const VOICE_COOLDOWN_TICKS: u32 = 15;
        if unit_ids.is_empty() || self.is_replay || self.end_game.is_some() {
            return;
        }
        if let Some(last) = self.last_voice_tick
            && self.marker_tick.wrapping_sub(last) < VOICE_COOLDOWN_TICKS
        {
            return;
        }
        let Some(snap) = self.latest_snapshot.as_ref() else {
            return;
        };
        let group: Vec<(FourCC, [i32; 3])> = unit_ids
            .iter()
            .filter_map(|&id| {
                snap.monsters
                    .iter()
                    .find(|m| m.active && m.controllable && m.monster_id == id)
                    .map(|m| (m.mons_tag, [m.x, m.y, m.z]))
            })
            .collect();
        let resolved = if let Some(sim) = self.sim.as_ref() {
            mandrake_m3_sim::resolve_monster_group_sound(&sim.data, &group, sound_type)
        } else {
            None
        };
        let Some((sound_tag, pos)) = resolved else {
            return;
        };
        self.last_voice_tick = Some(self.marker_tick);
        let ev = mandrake_m3_sim::M3SoundEvent {
            tick: self.sim_tick,
            sound_tag,
            position: Some(pos),
        };
        #[cfg(test)]
        self.emitted_voice_events.push(ev);
        let listener = self.sound_listener();
        self.audio.play_events(&self.map.archive, &[ev], &listener);
    }

    pub(super) fn emit_narrator_sound(
        &mut self,
        sound_index: usize,
        listener: &mandrake_audio::sound_manager::SoundListener,
    ) {
        if let Some(tag_id) = self
            .audio
            .play_game_sound(&self.map.archive, sound_index, listener)
        {
            #[cfg(test)]
            self.emitted_narrator_sounds
                .push((self.sim_tick, sound_index, tag_id));
            let _ = tag_id;
        }
    }

    pub(super) fn ui_for_size(&self, size: (u32, u32)) -> UiScale {
        if self.ui.window == size {
            return self.ui;
        }
        let mode = match self.ui.zoom {
            Some(percent) => UiScaleMode::Zoom(percent),
            None if self.ui.is_scaled() => UiScaleMode::Lines768,
            None => UiScaleMode::Native,
        };
        UiScale::new(mode, size.0, size.1)
    }

    pub(super) fn prune_selection(&mut self) {
        if self.selected_unit_ids.is_empty() {
            return;
        }
        let local_team = self.local_team_index();
        let Some(snap) = self.latest_snapshot.as_ref() else {
            return;
        };
        let looking = self.selection_machine.looking();
        self.selectable_ids_scratch.clear();
        for m in &snap.monsters {
            if m.active
                && !monster_is_hidden_submerged_enemy(m, local_team)
                && (looking || (m.controllable && local_team >= 0 && m.team_index == local_team))
            {
                self.selectable_ids_scratch.insert(m.monster_id);
            }
        }
        let selectable = &self.selectable_ids_scratch;
        self.selected_unit_ids.retain(|id| selectable.contains(id));
        if self.selected_unit_ids.is_empty() {
            self.selection_machine.stop_looking();
            self.exit_formation_mode();
            self.exit_special_targeting_mode();
        }
    }

    pub(super) fn sync_hud_from_snapshot(&mut self) {
        self.prune_selection();
        for (i, group) in self.control_groups.iter().enumerate() {
            self.hud_state.populated_unit_sets[i] = !group.is_empty();
        }
        if !self.selected_unit_ids.is_empty() && self.hud_state.active_bottom_button.is_none() {
            self.hud_state.active_bottom_button =
                Some(8 + self.active_formation.clamp(0, 9) as usize);
        } else if self.selected_unit_ids.is_empty() && self.is_replay {
            self.hud_state.active_bottom_button = None;
        }
        self.sync_console_prompt();
        if let Some(snap) = self.latest_snapshot.as_ref() {
            let local_team = self.local_team_index();
            let is_mp = self.sim.as_ref().is_some_and(M3Sim::is_network_game);
            let alliances = self.sim.as_ref().map_or([0; 16], |s| s.data.alliances);
            self.snapshot_rev = self.snapshot_rev.wrapping_add(1).max(1);
            self.hud_state.local_team = local_team;
            self.hud_state.is_multiplayer = is_mp;
            self.hud_state.alliances = alliances;
            self.hud_state.team_vitality_pct = team_vitality_pct_from_snapshot(snap, local_team);
            self.hud_state.selected_summary = selected_summary_from_snapshot(
                snap,
                &self.selected_unit_ids,
                &self.unit_names,
                local_team,
            );
            self.hud_state.carried_artifact_text = self.selected_carried_artifact_text();
            if let Some((text, alpha)) = self.subtitle_tracker.current(snap.tick) {
                self.hud_state.subtitle = Some(text.to_owned());
                self.hud_state.subtitle_alpha = alpha;
            } else {
                self.hud_state.subtitle = None;
                self.hud_state.subtitle_alpha = 0;
            }
            let history = self.subtitle_tracker.history();
            if self.hud_state.dialogue_history.len() != history.len()
                || self.hud_state.dialogue_history.last() != history.last()
            {
                self.hud_state.dialogue_history = history.to_vec();
            }
            self.hud_state.event_banner = self.casualty_tracker.current(snap.tick);
            if let Some(fade) = self.end_game.and_then(|eg| eg.current_fade()) {
                self.hud_state.fade = Some(fade);
            } else if let Some(fade) = snap.fade {
                self.hud_state.fade = compute_script_fade(fade, snap.tick);
            } else {
                self.hud_state.fade = None;
            }
        } else if let Some(fade) = self.end_game.and_then(|eg| eg.current_fade()) {
            self.hud_state.fade = Some(fade);
        }
    }

    pub(super) fn current_script_fade(&self) -> Option<M3ScreenFade> {
        self.latest_snapshot.as_ref().and_then(|snap| {
            snap.fade
                .and_then(|fade| compute_script_fade(fade, snap.tick))
        })
    }

    pub(super) fn begin_entry_fade(&mut self) {
        self.entry_fade = Some(M3EntryFade::new());
    }

    #[cfg(all(test, feature = "slow-tests"))]
    pub(super) fn effective_fade(&self, now: Instant) -> Option<M3ScreenFade> {
        let entry_alpha = self.entry_fade.map_or(0.0, |f| f.alpha(now));
        compose_entry_fade(self.hud_state.fade, entry_alpha)
    }

    pub(super) fn trigger_end_game_with_delay(&mut self, outcome: M3GameOutcome, delay_ticks: u32) {
        if self.end_game.is_some() {
            return;
        }
        let script_fade = self.current_script_fade();
        let mut eg = M3EndGame::with_delay(outcome, delay_ticks);
        if let Some(fade) = script_fade {
            if eg.is_fading() {
                eg.seed_fade_alpha(fade.alpha);
            } else {
                eg.finish_delay_if_opaque(fade.alpha);
            }
        }
        if eg.is_fading() {
            if let Some(sim) = self.sim.as_ref() {
                println!("{}", sim.carnage_report());
                eg.printed_report = true;
            }
            self.hud_state.fade = eg.current_fade();
        }
        self.end_game = Some(eg);
    }

    pub(super) fn push_player_command(&mut self, cmd: M3PlayerCommand) -> bool {
        if self.is_replay || self.end_game.is_some() {
            return false;
        }
        if let Some(sim) = self.sim.as_mut()
            && !sim.sniff_player_command(&cmd)
        {
            return false;
        }
        let voice = match &cmd {
            M3PlayerCommand::Move { unit_ids, .. }
            | M3PlayerCommand::Formation { unit_ids, .. }
            | M3PlayerCommand::Stop { unit_ids }
            | M3PlayerCommand::Scatter { unit_ids }
            | M3PlayerCommand::Guard { unit_ids }
            | M3PlayerCommand::Retreat { unit_ids }
            | M3PlayerCommand::PickUp { unit_ids, .. }
            | M3PlayerCommand::ObjectActivation { unit_ids, .. }
            | M3PlayerCommand::Rotate { unit_ids, .. } => Some((
                unit_ids.clone(),
                mandrake_tag::MonsterSoundType::MOVE_ORDER.0,
            )),
            M3PlayerCommand::Attack { unit_ids, .. }
            | M3PlayerCommand::AttackLocation { unit_ids, .. }
            | M3PlayerCommand::Special { unit_ids, .. } => Some((
                unit_ids.clone(),
                mandrake_tag::MonsterSoundType::ATTACK_ORDER.0,
            )),
            M3PlayerCommand::Taunt { .. } => None,
        };
        if let Some((ids, sound_type)) = voice {
            self.emit_unit_voice(&ids, sound_type);
        }
        #[cfg(test)]
        self.dispatched_commands.push(cmd.clone());
        if let Some(net) = self.net.as_mut() {
            if let Some(sim) = self.sim.as_ref() {
                net.play.queue_player_command(&cmd, sim);
            }
            return true;
        }
        if let Some(sim) = self.sim.as_mut() {
            if let Some(rec) = self.recording.as_mut() {
                rec.record_player_command(sim.tick, &cmd, sim);
            }
            sim.push_player_command(cmd);
        }
        true
    }

    pub(super) fn commandable_selection(&self) -> Vec<i16> {
        if self.selection_machine.looking() {
            Vec::new()
        } else {
            self.selected_unit_ids.clone()
        }
    }

    pub(super) fn step_sim_once(&mut self) {
        let listener = self.sound_listener();
        let was_waiting_end_game = self.end_game.as_ref().is_some_and(|eg| !eg.is_fading());
        let mut outcome_to_trigger: Option<(M3GameOutcome, u32)> = None;
        let mut sound_events = Vec::new();
        let mut casualty_voice: Option<usize> = None;
        let mut step_deaths: Vec<mandrake_m3_sim::M3DeathVisualEvent> = Vec::new();
        let mut stepped_sim = false;
        if let Some(sim) = self.sim.as_mut() {
            if self.is_replay && sim.tick >= sim.data.film.header.end_tick {
                let outcome = sim.map_actions.game_outcome.unwrap_or(M3GameOutcome {
                    kind: M3GameOutcomeKind::Defeat,
                    end_tick: sim.tick,
                    failed_objective: false,
                });
                outcome_to_trigger = Some((outcome, 0));
            } else {
                if !self.is_replay
                    && sim.tick != 0
                    && (sim.tick & mandrake_m3_sim::SYNC_SNAPSHOT_MASK) == 0
                    && let Some(rec) = self.recording.as_mut()
                {
                    rec.record_sync(sim.tick, sim.rng.state());
                }
                match sim.step() {
                    Ok(()) => {
                        sound_events = sim.drain_sound_events();
                        for ev in sim.drain_narration_events() {
                            if let Some(sub) = ev.subtitle.or_else(|| {
                                mandrake_m3_sim::data::resolve_sound_subtitle(
                                    &self.map.archive,
                                    ev.sound_tag,
                                )
                            }) {
                                self.subtitle_tracker.push(ev.tick, sub);
                            }
                        }
                        self.pending_blood_marks.extend(sim.drain_blood_marks());
                        self.pending_ground_stains.extend(sim.drain_ground_stains());
                        let deaths = sim.drain_death_events();
                        let explosions = sim.drain_explosion_events();
                        if let Some(rm) = self.ragdolls.as_mut() {
                            if !deaths.is_empty() {
                                rm.push_death_events(&deaths);
                            }
                            if !explosions.is_empty() {
                                rm.push_explosion_events(&explosions);
                            }
                        }
                        step_deaths = deaths;
                        stepped_sim = true;
                        let snap = sim.snapshot();
                        self.sim_tick = snap.tick;
                        self.casualty_tracker
                            .observe_snapshot(&snap, sim.local_player_team());
                        casualty_voice = self.casualty_tracker.poll_voice(snap.tick);
                        if !self.is_replay
                            && self.end_game.is_none()
                            && let Some(outcome) = snap.game_over
                        {
                            outcome_to_trigger = Some((outcome, END_CELEBRATION_TICKS));
                        }
                        self.prev_snapshot = self.latest_snapshot.take();
                        self.latest_snapshot = Some(snap);
                        self.snapshot_rev = self.snapshot_rev.wrapping_add(1).max(1);
                        if let Some(rec) = self.recording.as_mut() {
                            rec.maybe_checkpoint(self.sim_tick);
                        }
                    }
                    Err(stop) => {
                        warn!("Myth III sim stopped at tick {}: {}", sim.tick, stop.reason);
                        crate::crash_report::record_sim_stop(
                            "m3_sim_stop",
                            &format!("tick {}: {}", sim.tick, stop.reason),
                            None,
                        );
                        outcome_to_trigger = Some((
                            M3GameOutcome {
                                kind: M3GameOutcomeKind::Defeat,
                                end_tick: sim.tick,
                                failed_objective: true,
                            },
                            0,
                        ));
                    }
                }
            }
        } else {
            self.sim_tick = self.sim_tick.wrapping_add(1);
            casualty_voice = self.casualty_tracker.poll_voice(self.sim_tick);
        }

        if stepped_sim {
            self.record_m3_kills(&step_deaths);
            self.maybe_capture_m3_checkpoint();
        }
        if !sound_events.is_empty() {
            self.audio
                .play_events(&self.map.archive, &sound_events, &listener);
        }
        if let Some(sound_idx) = casualty_voice {
            self.emit_narrator_sound(sound_idx, &listener);
        }
        if let Some((outcome, delay_ticks)) = outcome_to_trigger {
            self.trigger_end_game_with_delay(outcome, delay_ticks);
        } else if was_waiting_end_game {
            let script_fade = self.current_script_fade();
            if let Some(eg) = self.end_game.as_mut() {
                let transitioned = script_fade
                    .is_some_and(|fade| eg.finish_delay_if_opaque(fade.alpha))
                    || eg.step_delay();
                if transitioned {
                    if let Some(fade) = script_fade {
                        eg.seed_fade_alpha(fade.alpha);
                    }
                    if !eg.printed_report
                        && let Some(sim) = self.sim.as_ref()
                    {
                        println!("{}", sim.carnage_report());
                        eg.printed_report = true;
                    }
                    self.hud_state.fade = eg.current_fade();
                }
            }
        }
        self.sync_camera_hint();
        self.sync_hud_from_snapshot();
    }

    pub(super) fn step_observer(&mut self) {
        self.marker_tick = self.marker_tick.wrapping_add(1);
        self.ground_markers.prune_expired(self.marker_tick);
        self.tick_target_object_highlight();
        self.hud_state.popup = self.popup_tracker.current(self.marker_tick);
        let orbit_dragging = self.middle_drag_last.is_some()
            || matches!(self.right_orbit_drag, Some(M3RightOrbitDrag::Active { .. }));
        let edge = match self.mouse {
            Some((x, y))
                if !self.dev_console.is_open()
                    && !orbit_dragging
                    && self.size.0 > 0
                    && self.size.1 > 0 =>
            {
                controls::edge_scroll_axes(
                    x,
                    y,
                    self.size.0 as f32,
                    self.size.1 as f32,
                    &self.controls.options,
                )
            }
            _ => Default::default(),
        };
        let wheel_axes = self.wheel.tick(self.controls.options.mouse_wheel);
        let mut axes =
            controls::sum_axes(&[self.controls.keyboard_axes(&self.keys), edge, wheel_axes]);
        if !self.is_replay && !self.hud_state.paused && self.end_game.is_none() {
            let input_action = input_action_from_axes(axes);
            if let Some(sim) = self.sim.as_mut()
                && !sim.handle_action_sniffing(&input_action).survives()
            {
                axes = Default::default();
            }
        }
        let camera_locked = self.camera_control.user_camera_locked();
        if !camera_locked && axes_nonzero(axes) {
            self.scripted_camera_pan = None;
        }
        self.observer.zoom_locked = self.keys.modifiers().shift;
        self.camera_before = self.camera.current_state();
        if let Some(pan) = self.scripted_camera_pan.as_mut() {
            if pan.advance(&mut self.observer) {
                self.scripted_camera_pan = None;
                if camera_locked && !self.camera_control.keep_control {
                    self.camera_control.flags = 0;
                }
            }
        } else if camera_locked {
            crate::camera_control::step_user_observer(
                &self.camera_control,
                &mut self.observer,
                Default::default(),
                None,
            );
        } else {
            crate::camera_control::step_free_observer(
                &self.camera_control,
                &mut self.observer,
                axes,
                None,
            );
        }
        place_camera_at(&self.map.mesh.mesh, &self.observer, &mut self.camera);
        if !self.mouse_input.left
            && !self.mouse_input.right
            && self.middle_drag_last.is_none()
            && self.right_orbit_drag.is_none()
            && self
                .controls
                .is_held(ControlAction::CenterSelection, &self.keys)
        {
            self.center_selection();
        }
        self.render_camera = self.camera.clone();
        self.apply_camera_shake();
        self.poll_selection();

        let listener = self.sound_listener();
        self.audio.update(1, &listener);

        if let Some(eg) = self.end_game.as_mut()
            && eg.is_fading()
        {
            let (fade, done) = eg.step();
            self.hud_state.fade = Some(fade);
            if done {
                self.exit = true;
            }
            return;
        }

        if !self.hud_state.paused && self.net.is_none() && !self.is_replay_seeking() {
            let speed = i32::from(GAME_SPEEDS[self.speed_index]);
            self.speed_accum += speed;
            while self.speed_accum >= 0x100
                && !self.end_game.as_ref().is_some_and(M3EndGame::is_fading)
            {
                self.speed_accum -= 0x100;
                self.step_sim_once();
            }
        }
    }

    pub(super) fn poll_network_frame(&mut self, observer_polls: u32) {
        let Some(mut net) = self.net.take() else {
            return;
        };
        let polls = if net.takes_polls() { observer_polls } else { 0 };
        let listener = self.sound_listener();
        let local_team = self.local_team_index();
        let mut sound_events = Vec::new();
        let mut casualty_voice: Option<usize> = None;
        let mut outcome_to_trigger: Option<M3GameOutcome> = None;

        let net_frame = if let Some(sim) = self.sim.as_mut() {
            let mut frame = net.frame(sim, polls);
            if frame.stepped > 0 {
                sound_events = sim.drain_sound_events();
                for ev in sim.drain_narration_events() {
                    if let Some(sub) = ev.subtitle.or_else(|| {
                        mandrake_m3_sim::data::resolve_sound_subtitle(
                            &self.map.archive,
                            ev.sound_tag,
                        )
                    }) {
                        self.subtitle_tracker.push(ev.tick, sub);
                    }
                }
                self.pending_blood_marks.extend(sim.drain_blood_marks());
                self.pending_ground_stains.extend(sim.drain_ground_stains());
                if let Some(rm) = self.ragdolls.as_mut() {
                    let deaths = sim.drain_death_events();
                    if !deaths.is_empty() {
                        rm.push_death_events(&deaths);
                    }
                    let explosions = sim.drain_explosion_events();
                    if !explosions.is_empty() {
                        rm.push_explosion_events(&explosions);
                    }
                } else {
                    let _ = sim.drain_death_events();
                    let _ = sim.drain_explosion_events();
                }
                let snap = sim.snapshot();
                self.sim_tick = snap.tick;
                let trade_applied = sim
                    .local_unit_trading_state()
                    .is_some_and(|st| st.unit_trading_applied);
                if trade_applied && !self.last_unit_trading_applied {
                    self.last_unit_trading_applied = true;
                    self.casualty_tracker
                        .sync_baseline_snapshot(&snap, local_team);
                } else {
                    self.casualty_tracker.observe_snapshot(&snap, local_team);
                }
                casualty_voice = self.casualty_tracker.poll_voice(snap.tick);
                self.prev_snapshot = frame
                    .penultimate_snapshot
                    .take()
                    .filter(|ps| ps.tick < snap.tick)
                    .or_else(|| self.latest_snapshot.take());
                self.latest_snapshot = Some(snap);
                self.net_sim_step_at = Some(self.last_tick);
                self.snapshot_rev = self.snapshot_rev.wrapping_add(1).max(1);
            }
            if sim.game_over() && self.end_game.is_none() {
                outcome_to_trigger = Some(sim.local_game_outcome().unwrap_or(M3GameOutcome {
                    kind: M3GameOutcomeKind::Defeat,
                    end_tick: sim.tick,
                    failed_objective: false,
                }));
            }
            frame
        } else {
            super::net::M3WindowNetFrame::default()
        };

        for (chat, shown) in net_frame.chats {
            if shown {
                let sender = net.player_name(chat.player);
                let line = if chat.team_only {
                    format!("[Team] {sender}: {}", chat.message)
                } else {
                    format!("{sender}: {}", chat.message)
                };
                self.subtitle_tracker.push(self.sim_tick, line);
            }
        }
        for (_, name) in net_frame.dropped {
            let line = net.left_line(&name);
            self.subtitle_tracker.push(self.sim_tick, line.clone());
            self.show_popup(line, None, M3_POPUP_ACTION_HOLD_TICKS);
        }
        for oos in net_frame.out_of_sync {
            let line = oos.line_text();
            self.subtitle_tracker.push(self.sim_tick, line.clone());
            self.show_popup("Out of Sync", Some(line), M3_POPUP_ACTION_HOLD_TICKS);
        }
        if net_frame.host_lost {
            let line = net.host_lost_line();
            self.subtitle_tracker.push(self.sim_tick, line.clone());
            self.show_popup(line, None, M3_POPUP_ACTION_HOLD_TICKS);
            self.exit = true;
        }
        if !self.managed_by_menus && net.may_leave() {
            self.exit = true;
        }
        self.net = Some(net);

        if !sound_events.is_empty() {
            self.audio
                .play_events(&self.map.archive, &sound_events, &listener);
        }
        if let Some(sound_idx) = casualty_voice {
            self.emit_narrator_sound(sound_idx, &listener);
        }
        if let Some(outcome) = outcome_to_trigger {
            self.trigger_end_game_with_delay(outcome, 0);
        }
        if net_frame.stepped > 0 {
            self.sync_camera_hint();
            self.sync_hud_from_snapshot();
        }
    }

    pub(super) fn tick_to(&mut self, now: Instant) {
        let _phase = crate::app::guard::enter_phase(crate::app::guard::HangPhase::M3Tick);
        self.last_tick = catch_up_from(self.last_tick, now);
        let mut observer_polls: u32 = 0;
        while now.saturating_duration_since(self.last_tick) >= OBSERVER_TICK {
            self.last_tick += OBSERVER_TICK;
            observer_polls = observer_polls.saturating_add(1);
            self.step_observer();
        }
        if self.net.is_some() {
            self.poll_network_frame(observer_polls);
        }
        if self.is_replay_seeking() {
            self.step_replay_seek_budgeted();
        }
        let alpha = camera_alpha(now.saturating_duration_since(self.last_tick));
        self.render_alpha = if self.net.is_some() {
            if self.end_game.as_ref().is_some_and(M3EndGame::is_fading) {
                1.0
            } else if let Some(step_at) = self.net_sim_step_at {
                camera_alpha(now.saturating_duration_since(step_at))
            } else {
                1.0
            }
        } else if self.hud_state.paused || self.end_game.as_ref().is_some_and(M3EndGame::is_fading)
        {
            1.0
        } else {
            let speed = i32::from(GAME_SPEEDS[self.speed_index]);
            if speed > 0 && speed < 0x100 {
                ((self.speed_accum as f32 + alpha * speed as f32) / 256.0).clamp(0.0, 1.0)
            } else {
                alpha
            }
        };
        self.render_camera = if alpha < 1.0 {
            self.camera.interpolate(&self.camera_before, alpha)
        } else {
            self.camera.clone()
        };
        self.apply_camera_shake();
    }
    pub(super) fn set_os_cursor_visible(&mut self, visible: bool) {
        let want_hidden = !visible && self.has_custom_cursor;
        if self.os_cursor_hidden != want_hidden {
            if let Some(window) = &self.window {
                window.set_cursor_visible(!want_hidden);
            }
            self.os_cursor_hidden = want_hidden;
        }
    }

    pub(super) fn confined_cursor_on_leave(&self, is_fullscreen: bool) -> Option<(f64, f64)> {
        if !is_fullscreen
            || !self.controls.options.confine_cursor
            || !self.focused
            || self.dev_console.is_open()
            || self.suppress_hud_cursor
            || self.pending_menu_overlay.is_some()
        {
            return None;
        }
        let pos = self.mouse?;
        crate::app::input::confined_cursor_target(pos, self.size)
    }

    pub(super) fn keep_cursor_in_window(&mut self) -> bool {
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
        self.mouse = Some((x as f32, y as f32));
        self.mouse_input.cursor = (x.floor() as i32, y.floor() as i32);
        self.set_os_cursor_visible(false);
        true
    }

    pub(super) fn active_cursor_kind(&self) -> M3CursorKind {
        if self.middle_drag_last.is_some()
            || matches!(self.right_orbit_drag, Some(M3RightOrbitDrag::Active { .. }))
        {
            return M3CursorKind::Hand;
        }
        if let Some((x, y)) = self.mouse
            && !self.dev_console.is_open()
            && self.size.0 > 0
            && self.size.1 > 0
        {
            let edge = controls::edge_scroll_axes(
                x,
                y,
                self.size.0 as f32,
                self.size.1 as f32,
                &self.controls.options,
            );
            if axes_nonzero(edge) {
                return M3CursorKind::Scroll;
            }
        }
        if !self.is_replay && self.end_game.is_none() {
            let mode = self.selection_machine.context.selection_mode;
            if mode == SELECTION_MODE_SPECIAL || mode == SELECTION_MODE_ATTACK_GROUND {
                return M3CursorKind::Attack;
            }
            let local_team = self.local_team_index();
            if local_team >= 0
                && !self.selected_unit_ids.is_empty()
                && let Some(hovered_id) = self.hovered_monster_id
                && let Some(snap) = self.latest_snapshot.as_ref()
                && snap.monsters.iter().any(|m| {
                    m.active
                        && m.monster_id == hovered_id
                        && !self.hud_state.is_allied_with_local(m.team_index)
                        && !m.is_ambient
                })
            {
                return M3CursorKind::Attack;
            }
        }
        if self.hud_state.minimap_pen_active {
            return M3CursorKind::Hand;
        }
        M3CursorKind::Default
    }

    pub(super) fn sync_hud_cursor(&mut self) {
        self.hud_state.cursor = if self.suppress_hud_cursor || self.dev_console.is_open() {
            None
        } else {
            self.mouse.map(|pos| M3HudCursor {
                pos,
                kind: self.active_cursor_kind(),
            })
        };
    }

    pub(super) fn cancel_active_mouse_input(&mut self) {
        self.middle_drag_last = None;
        self.right_orbit_drag = None;
        self.mouse_input.clear_buttons();
        self.hud_left_down = false;
        let _ = self.replay_hud_on_left_up();
        self.pending_clear_selection = false;
        self.hud_state.selection_box = None;
        self.hud_state.formation_line = None;
        self.ground_markers.clear_preview();
        self.hovered_monster_id = None;
        if let Some(scene) = self.scene.as_mut() {
            scene.hud.cancel_input();
        }
    }
}

impl GameScene for M3WindowApp {
    fn opening_title(&self) -> Option<String> {
        Some(self.title())
    }

    fn hides_system_cursor(&self) -> bool {
        self.has_custom_cursor && !self.dev_console.is_open()
    }

    fn dev_console_open(&self) -> bool {
        self.dev_console.is_open()
    }

    fn on_window(&mut self, _host: &ShellHost, window: &std::sync::Arc<winit::window::Window>) {
        self.window = Some(std::sync::Arc::clone(window));
        if self.hides_system_cursor() {
            window.set_cursor_visible(false);
            self.os_cursor_hidden = true;
        }
    }

    fn finish(&mut self) {
        self.set_os_cursor_visible(true);
        self.audio.stop_all();
        if let Some(rm) = self.ragdolls.as_mut() {
            rm.clear();
        }
        if let Some(net) = self.net.take() {
            net.leave();
            return;
        }
        if !self.is_replay
            && let Some(rec) = self.recording.as_mut()
        {
            rec.write_last_recording(self.sim_tick, None);
        }
    }

    fn on_event(&mut self, host: &mut ShellHost, event_loop: &ActiveEventLoop, event: WindowEvent) {
        host.scene_event(self, event_loop, event);
    }

    fn on_wait(&mut self, host: &mut ShellHost, event_loop: &ActiveEventLoop) {
        host.scene_wait(self, event_loop);
    }

    fn game_tick(&self) -> Option<u32> {
        Some(self.sim_tick)
    }

    fn release_gpu(&mut self) -> bool {
        self.set_os_cursor_visible(true);
        self.window = None;
        self.scene = None;
        self.depth = None;
        self.scene_scale = None;
        true
    }
}

impl FrameScene for M3WindowApp {
    fn title(&self) -> String {
        if self.net.is_some() {
            format!(
                "Myth III — {} ({}) (network game)",
                self.map.mesh_name, self.map.mesh.mesh.mesh_id
            )
        } else {
            format!(
                "Myth III — {} ({})",
                self.map.mesh_name, self.map.mesh.mesh.mesh_id
            )
        }
    }

    fn window_event(&mut self, event: &WindowEvent, size: (u32, u32)) {
        self.size = size;
        let console_open = self.dev_console.is_open();
        match event {
            WindowEvent::CursorEntered { .. } => {
                self.set_os_cursor_visible(console_open);
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.set_os_cursor_visible(console_open);
                let (x, y) = (position.x as f32, position.y as f32);
                self.mouse = Some((x, y));
                self.mouse_input.cursor = (position.x.floor() as i32, position.y.floor() as i32);
                if console_open {
                    return;
                }
                if self.middle_drag_last.is_some() {
                    self.middle_mouse_drag(x, y);
                } else if self.right_orbit_drag.is_some() {
                    self.right_mouse_drag(x, y);
                } else if self.replay_hud_on_move(x, y, size) {
                } else {
                    let ui = self.ui_for_size(size);
                    if let Some(scene) = self.scene.as_mut() {
                        let action = scene.hud.on_mouse_move(x, y, ui, &self.hud_state);
                        self.apply_hud_action(action);
                    }
                    if !self.mouse_input.left && !self.mouse_input.right && !self.hud_left_down {
                        self.update_hover(x, y);
                    }
                }
            }
            WindowEvent::MouseInput { state, .. } if console_open => {
                if *state == ElementState::Released {
                    self.cancel_active_mouse_input();
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                if let Some((x, y)) = self.mouse {
                    let ui = self.ui_for_size(size);
                    let pressed = *state == ElementState::Pressed;
                    if pressed {
                        if self.replay_hud_on_left_down(x, y, size) {
                            return;
                        }
                        let hud_action = if let Some(scene) = self.scene.as_mut() {
                            scene.hud.on_mouse_down(x, y, ui, &self.hud_state)
                        } else {
                            M3HudAction::None
                        };
                        if hud_action != M3HudAction::None {
                            self.hud_left_down = true;
                            self.apply_hud_action(hud_action);
                        } else {
                            self.mouse_input.press(true);
                        }
                    } else if self.replay_hud_on_left_up() {
                    } else if self.hud_left_down {
                        self.hud_left_down = false;
                        if let Some(scene) = self.scene.as_mut() {
                            let hud_action = scene.hud.on_mouse_up(x, y, ui, &self.hud_state);
                            self.apply_hud_action(hud_action);
                        }
                    } else {
                        self.mouse_input.release(true);
                    }
                } else if *state == ElementState::Released {
                    let _ = self.replay_hud_on_left_up();
                    self.hud_left_down = false;
                    self.mouse_input.release(true);
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Right,
                ..
            } => match state {
                ElementState::Pressed => {
                    if self
                        .mouse
                        .is_some_and(|(x, y)| self.replay_hud_contains(x, y, size))
                    {
                        return;
                    }
                    self.handle_right_mouse_press();
                }
                ElementState::Released => self.handle_right_mouse_release(),
            },
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Middle,
                ..
            } => match state {
                ElementState::Pressed => {
                    self.middle_drag_last = self.mouse;
                }
                ElementState::Released => {
                    self.middle_drag_last = None;
                }
            },
            WindowEvent::CursorLeft { .. } => {
                if self.keep_cursor_in_window() {
                    return;
                }
                self.set_os_cursor_visible(true);
                self.mouse = None;
                self.middle_drag_last = None;
                self.right_orbit_drag = None;
                let _ = self.replay_hud_on_left_up();
            }
            WindowEvent::Focused(true) => {
                self.focused = true;
            }
            WindowEvent::Focused(false) => {
                self.focused = false;
                self.set_os_cursor_visible(true);
                self.mouse = None;
                self.middle_drag_last = None;
                self.right_orbit_drag = None;
                self.pending_waypoints.clear();
                self.last_formation_press = None;
                self.keys = HeldKeys::default();
                self.volume_adjust.reset();
                self.update_dialogue_history_open(None);
                self.wheel.clear();
                self.wheel_notches.clear();
                self.observer.stop();
                self.mouse_input.clear_buttons();
                self.hud_left_down = false;
                let _ = self.replay_hud_on_left_up();
                self.pending_clear_selection = false;
                self.hud_state.selection_box = None;
                self.hud_state.formation_line = None;
                self.ground_markers.clear_preview();
                if let Some(scene) = self.scene.as_mut() {
                    scene.hud.cancel_input();
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.winit_modifiers = modifiers.state();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if self.handle_dev_console_key(event) {
                    return;
                }
                let code = match event.physical_key {
                    PhysicalKey::Code(code) => Some(code),
                    PhysicalKey::Unidentified(_) => None,
                };
                if self.chat_input.is_some() {
                    self.handle_chat_key(code, event.state, event.text.as_deref());
                    return;
                }
                let mapped = crate::app::input::myth_key_for_event(
                    event,
                    self.controls.options.system_keyboard_layout,
                );
                self.handle_key_input_with(code, mapped, event.state, event.repeat);
            }
            WindowEvent::MouseWheel { delta, .. } => {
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
        self.size = frame.size;
        self.ui = frame.ui;
        let now = Instant::now();
        self.frame_timing.record(now);
        let frame_start = now;
        self.tick_to(now);
        self.poll_volume_adjustment();
        if self.entry_fade.is_some_and(|f| f.is_done(now)) {
            self.entry_fade = None;
        }
        let wall_dt = now
            .saturating_duration_since(self.last_ragdoll_frame)
            .as_secs_f32();
        self.last_ragdoll_frame = now;
        if let Some(rm) = self.ragdolls.as_mut()
            && let Some(snap) = self.latest_snapshot.as_ref()
        {
            let sim_dt = if self.hud_state.paused
                || self.end_game.as_ref().is_some_and(M3EndGame::is_fading)
            {
                0.0
            } else {
                wall_dt * (f32::from(GAME_SPEEDS[self.speed_index]) / 256.0)
            };
            rm.sync_and_step(
                &self.map.archive,
                &self.map.mesh,
                snap,
                self.prev_snapshot.as_ref(),
                self.render_alpha,
                sim_dt,
            );
        }
        self.fps
            .frame_presented(self.machine_clock.elapsed().as_millis() as u32);
        self.sync_fps_text();

        self.sync_hud_cursor();
        self.sync_replay_theater_for_render();
        let target_object_ring = self.active_target_object_ring();
        let show_all_status_bars = self.show_all_status_bars();
        let _render_phase = crate::app::guard::enter_phase(crate::app::guard::HangPhase::M3Render);
        let scene_scale = mandrake_render::SceneScaleTarget::ensure(
            &mut self.scene_scale,
            frame.device,
            frame.size,
            self.args.resolution_scale,
            frame.formats.scene,
            frame.formats.interface,
        );
        let depth = match scene_scale {
            Some(scaled) => scaled.depth_view(),
            None => {
                if self.depth.as_ref().is_none_or(|(s, _)| *s != frame.size) {
                    let view = crate::render_passes::create_depth_view(
                        frame.device,
                        frame.size.0,
                        frame.size.1,
                    );
                    self.depth = Some((frame.size, view));
                }
                let Some((_, depth)) = self.depth.as_ref() else {
                    return;
                };
                depth
            }
        };

        let map = &self.map;
        let live_sim = self.sim.is_some();
        let scene = self.scene.get_or_insert_with(|| {
            let mut built = M3GpuScene::new_with_streaming(
                frame.device,
                frame.queue,
                map,
                frame.formats.scene,
                frame.formats.interface,
                frame.size,
                live_sim,
                self.args.async_streaming_enabled(),
                self.args.stream_budget_mb_value(),
            );
            built.set_enhanced_fire(
                frame.device,
                frame.queue,
                &map.archive,
                self.args.fire_enhanced_enabled(),
            );
            built.set_point_light_shadows_enabled(
                self.args.lighting != Some(crate::args::Lighting::Off),
            );
            built.set_ao_config(self.ao_config);
            if let Some(sim) = self.sim.as_ref() {
                if built.streamer.is_enabled() {
                    built.prewarm_sim_assets_streaming(map, sim, frame.device, frame.queue);
                } else {
                    built.prewarm_sim_assets(map, sim, frame.device, frame.queue);
                }
            }
            if let Some(rm) = self.ragdolls.as_mut() {
                built.sync_shared_skmds_to_ragdolls(rm);
            }
            let active_units = self
                .latest_snapshot
                .as_ref()
                .map_or(built.unit_count, |s| s.monsters.iter().filter(|m| m.active).count());
            println!(
                "Myth III window: {} ('{}', {}): {} scenery, {} units, {} grsp, {} local lights (Esc to quit)",
                map.mesh.mesh.mesh_id,
                map.mesh_name,
                if self.is_replay {
                    "replay"
                } else if self.net.is_some() {
                    "network"
                } else {
                    "live solo"
                },
                built.scen_count,
                active_units,
                built.grsp_count(),
                built.local_lights.len(),
            );
            built
        });

        if let Some(enhanced) = self.pending_enhanced_fire.take() {
            scene.set_enhanced_fire(frame.device, frame.queue, &self.map.archive, enhanced);
        }

        match self.pending_scene_jump_reset.take() {
            Some(M3SceneJumpReset::RewindAll) => scene.reset_for_rewind(frame.queue, &self.map),
            Some(M3SceneJumpReset::ForwardVfx) => scene.reset_transient_vfx(),
            None => {}
        }
        if !self.pending_blood_marks.is_empty() || !self.pending_ground_stains.is_empty() {
            scene.paint_stains(
                frame.queue,
                &self.map,
                &self.pending_blood_marks,
                &self.pending_ground_stains,
            );
            self.pending_blood_marks.clear();
            self.pending_ground_stains.clear();
        }
        if let Some(snap) = self.latest_snapshot.as_ref() {
            self.hud_units_cache.sync(
                &mut self.hud_state,
                &self.map.mesh.mesh,
                self.snapshot_rev,
                self.prev_snapshot.as_ref(),
                snap,
                self.render_alpha,
                &self.selected_unit_ids,
                &mut self.selected_set_scratch,
                self.hovered_monster_id,
                show_all_status_bars,
            );
        }
        self.ground_markers
            .fill_active_markers(self.marker_tick, &mut self.ground_markers_scratch);
        let saved_fade = self.hud_state.fade;
        let entry_alpha = self.entry_fade.map_or(0.0, |f| f.alpha(now));
        self.hud_state.fade = compose_entry_fade(saved_fade, entry_alpha);
        scene.set_target_object_highlight(target_object_ring);
        scene.set_show_all_status_bars(show_all_status_bars);
        scene.set_ao_config(self.ao_config);
        let replay_hud = self
            .is_replay
            .then(|| {
                self.net
                    .is_none()
                    .then(|| {
                        self.replay_theater
                            .as_ref()
                            .filter(|t| t.state.visible)
                            .map(|t| (&t.state, &t.stats, &t.kill_feed))
                    })
                    .flatten()
            })
            .flatten();
        let console_cursor = crate::dev_console::DevConsole::cursor_blink_visible(
            self.machine_clock.elapsed().as_millis() as u64,
        );
        let dev_console = self
            .dev_console
            .is_open()
            .then_some((&self.dev_console, console_cursor));
        if frame.flush_streaming {
            scene.drain_streaming_sync(frame.device, frame.queue);
        } else {
            scene.pump_streaming(frame.device, frame.queue);
        }
        scene.render_scaled_with_replay_hud(
            frame.device,
            frame.queue,
            frame.encoder,
            frame.color,
            frame.interface,
            depth,
            scene_scale,
            frame.ui,
            self.ui_filter,
            &self.render_camera,
            &self.map,
            self.latest_snapshot.as_ref(),
            self.prev_snapshot.as_ref(),
            self.render_alpha,
            &self.hud_state,
            &self.ground_markers_scratch,
            self.sim_tick,
            self.ragdolls.as_mut(),
            replay_hud,
            dev_console,
        );
        self.hud_state.fade = saved_fade;
        if let Some(entry_fade) = &mut self.entry_fade {
            entry_fade.mark_first_frame_drawn(Instant::now());
        }
        if let Some(budget) = self.frame_budget.as_mut() {
            let elapsed_ms = frame_start.elapsed().as_secs_f32() * 1000.0;
            let ragdoll_stats = self.ragdolls.as_ref().map(M3RagdollManager::last_stats);
            if budget.record(Instant::now(), elapsed_ms, ragdoll_stats) {
                self.exit = true;
            }
        }
    }

    fn wants_exit(&self) -> bool {
        self.exit
    }

    fn submitted(&mut self, submit_ms: f32, present_ms: f32) {
        if let Some(budget) = self.frame_budget.as_mut() {
            budget.record_submit(submit_ms, present_ms);
        }
    }

    fn shot_info(&self, size: (u32, u32)) -> crate::screenshot::ShotInfo {
        let o = self
            .camera_control
            .observer(&self.observer, self.camera_frame());
        let c = &self.render_camera;
        crate::screenshot::ShotInfo {
            film: self.args.replay.clone(),
            mesh: self.map.mesh_name.clone(),
            mesh_id: self.map.mesh.mesh.mesh_id.to_string(),
            difficulty: Some(
                self.sim
                    .as_ref()
                    .map_or(self.args.difficulty, |s| s.difficulty),
            ),
            tick: self.sim_tick,
            subtitle: self
                .hud_state
                .subtitle
                .as_ref()
                .map(|s| s.as_bytes().to_vec()),
            size,
            observer: [o.x, o.y, o.z, o.facing, o.pitch, o.zoom],
            view_camera: [
                c.target[0],
                c.target[1],
                c.target[2],
                c.distance,
                c.yaw,
                c.pitch,
            ],
            game_speed: GAME_SPEEDS[self.speed_index],
            paused: self.hud_state.paused,
            selection: self
                .selected_unit_ids
                .iter()
                .map(|&id| id.max(0) as u32)
                .collect(),
            fraction: 0,
            sampling: crate::screenshot::ShotInfo::sampling_name(self.args.sampling),
            fog: self.args.fog.unwrap_or(crate::args::Fog::Engine),
            fog_seconds: 0.0,
            reflection_soft_edge: false,
            hover: self.mouse,
            caps_lock: self.caps_lock_key.is_down(),
            overhead_map: self.hud_state.overhead_map_visible,
            ui_scale: crate::screenshot::ShotInfo::ui_scale_name(self.ui),
            argv: std::env::args().collect(),
            cwd: std::env::current_dir().ok(),
        }
    }

    fn print_line(&mut self, line: &str) {
        if crate::screenshot::is_saved_line(line) {
            self.notify_screenshot_saved();
        } else if let Some(reason) = crate::screenshot::failed_reason(line) {
            self.show_popup(
                "Screenshot Failed".to_owned(),
                Some(reason.to_owned()),
                M3_POPUP_ACTION_HOLD_TICKS,
            );
        } else if !line.is_empty() {
            self.show_popup(line.to_owned(), None, M3_POPUP_ACTION_HOLD_TICKS);
        }
    }

    fn flush_last_recording(&mut self) -> Option<std::path::PathBuf> {
        let rec = self.recording.as_mut()?;
        rec.write_last_recording(self.sim_tick, None)
    }

    fn current_camera(&self) -> Option<[f32; 6]> {
        let c = &self.camera;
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

impl M3WindowApp {
    pub(super) fn postgame_report(&self) -> mandrake_session::PostgameReport {
        let won = if self.net.is_some() {
            self.sim
                .as_ref()
                .and_then(M3Sim::local_game_outcome)
                .is_some_and(|o| o.kind == M3GameOutcomeKind::Victory)
        } else {
            self.end_game
                .as_ref()
                .is_some_and(|eg| eg.outcome.kind == M3GameOutcomeKind::Victory)
        };
        let end_code = if won { 1 } else { 2 };
        let epilogue = self.sim.as_ref().map(|sim| {
            crate::m3_menu::epilogue_page_from_carnage(
                &self.map.archive,
                self.map.mesh.mesh.mesh_id,
                sim.difficulty,
                &sim.carnage_report(),
            )
        });
        let pages = self.sim.as_ref().map(crate::m3_menu::film_pages_from_sim);
        mandrake_session::PostgameReport {
            map: mandrake_session::Text(self.map.mesh_name.as_bytes().to_vec()),
            end_tick: self.sim_tick as i32,
            end_code,
            film: self.is_replay,
            epilogue,
            pages,
            ..mandrake_session::PostgameReport::default()
        }
    }

    pub(super) fn map_end_veterans(&self) -> Vec<M3MonsterInitializer> {
        if self.is_replay {
            return Vec::new();
        }
        if let Some(net) = self.net.as_ref() {
            if !net.play.survivors().is_empty() {
                return net.play.survivors().to_vec();
            }
            return self
                .sim
                .as_ref()
                .map_or_else(Vec::new, M3Sim::build_veterans);
        }
        let won = self
            .end_game
            .as_ref()
            .is_some_and(|eg| eg.outcome.kind == M3GameOutcomeKind::Victory);
        self.sim
            .as_ref()
            .map_or_else(Vec::new, |sim| sim.map_end_veterans(won))
    }

    pub(super) fn take_pending_menu_overlay(&mut self) -> Option<M3OverlayRequest> {
        self.pending_menu_overlay.take()
    }

    pub(super) fn set_last_recording_dir(&mut self, dir: Option<PathBuf>) {
        crate::crash_report::set_last_recording_path(
            dir.as_ref().map(|d| d.join("Last Recording")),
        );
        if let Some(rec) = self.recording.as_mut() {
            rec.last_recording_dir = dir;
        }
    }

    pub(super) fn camera_frame(&self) -> WorldFrame {
        WorldFrame {
            half_width: f32::from(self.map.mesh.mesh.cell_width) * 0.5,
            half_height: f32::from(self.map.mesh.mesh.cell_height) * 0.5,
        }
    }

    pub(super) fn saved_observer(&self) -> M3SavedObserver {
        let observer = self
            .camera_control
            .observer(&self.observer, self.camera_frame());
        let location = observer.location();
        M3SavedObserver {
            x: location.point.0,
            y: location.point.1,
            facing: location.facing as i16,
            zoom: observer.zoom_factor(),
        }
    }

    pub(super) fn restore_saved_camera(&mut self, saved: Option<M3SavedObserver>) {
        self.scripted_camera_pan = None;
        self.saved_camera_pose = None;
        self.camera_control.flags = 0;
        self.camera_control.keep_control = false;
        if let Some(snap) = self.latest_snapshot.as_ref() {
            if let Some(last) = snap.camera_actions.last() {
                self.last_applied_camera_seq = Some(last.seq);
            }
            self.last_applied_camera_hint_tick = snap
                .camera_hint
                .map(|h| h.tick)
                .or_else(|| snap.camera_actions.last().map(|a| a.tick));
        }
        if let Some(saved) = saved {
            let frame = self.camera_frame();
            let location = crate::camera_control::ObserverLocation {
                point: (saved.x, saved.y),
                facing: saved.facing as u16,
            };
            let zoom = (saved.zoom as f32 / 65536.0)
                .clamp(self.observer.min_zoom, myth_observer::MAX_ZOOM);
            let interpolate = std::mem::replace(&mut self.camera_control.interpolate, false);
            self.camera_control.set_actual_observer_location_and_zoom(
                location,
                zoom,
                self.sim_tick as i32,
                &mut self.observer,
                frame,
            );
            self.camera_control.interpolate = interpolate;
            place_camera_at(&self.map.mesh.mesh, &self.observer, &mut self.camera);
            self.camera_before = self.camera.current_state();
            self.render_camera = self.camera.clone();
        }
    }

    pub(super) fn build_save_recording(&self, snapshot: Option<Snapshot>) -> Option<M3Recording> {
        let thumb = snapshot
            .and_then(|s| {
                (s.width > 0
                    && s.height > 0
                    && s.rgba.len() == (s.width as usize) * (s.height as usize) * 4)
                    .then(|| M3Thumbnail::from_rgba(s.width as u16, s.height as u16, &s.rgba))
            })
            .unwrap_or_else(M3Thumbnail::black)
            .with_observer(self.saved_observer());
        self.recording
            .as_ref()
            .map(|r| r.snapshot_recording(self.sim_tick, Some(thumb)))
    }

    pub(super) fn capture_thumbnail(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        formats: crate::window_surface::SurfaceFormats,
    ) -> Snapshot {
        let size = (
            u32::from(M3Thumbnail::EXPECTED_WIDTH),
            u32::from(M3Thumbnail::EXPECTED_HEIGHT),
        );
        let live_sim = self.sim.is_some();
        let scene = self.scene.get_or_insert_with(|| {
            let mut built = M3GpuScene::new(
                device,
                queue,
                &self.map,
                formats.scene,
                formats.interface,
                size,
                live_sim,
            );
            built.set_enhanced_fire(
                device,
                queue,
                &self.map.archive,
                self.args.fire_enhanced_enabled(),
            );
            built.set_point_light_shadows_enabled(
                self.args.lighting != Some(crate::args::Lighting::Off),
            );
            built.set_ao_config(self.ao_config);
            built
        });
        scene.drain_streaming_sync(device, queue);
        let view_formats: &[wgpu::TextureFormat] = if formats.interface != formats.scene {
            &[formats.interface]
        } else {
            &[]
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("M3 Save Thumbnail Texture"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: formats.scene,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats,
        });
        let color = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let interface = texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(formats.interface),
            ..Default::default()
        });
        let depth = crate::render_passes::create_depth_view(device, size.0, size.1);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("M3 Save Thumbnail Encoder"),
        });
        let ui = UiScale::new(UiScaleMode::Native, size.0, size.1);
        let mut clean_hud = self.hud_state.clone();
        clean_hud.paused = false;
        clean_hud.hints_open = false;
        clean_hud.status_bar_visible = false;
        clean_hud.overhead_map_visible = false;
        clean_hud.fade = None;
        clean_hud.selection_box = None;
        clean_hud.formation_line = None;
        clean_hud.cursor = None;
        let prev_status_bars = scene.show_all_status_bars;
        scene.set_show_all_status_bars(false);
        {
            let _phase = crate::app::guard::enter_phase(crate::app::guard::HangPhase::M3Render);
            scene.render_scaled(
                device,
                queue,
                &mut encoder,
                &color,
                &interface,
                &depth,
                None,
                ui,
                self.ui_filter,
                &self.render_camera,
                &self.map,
                self.latest_snapshot.as_ref(),
                self.prev_snapshot.as_ref(),
                1.0,
                &clean_hud,
                &[],
                self.sim_tick,
                self.ragdolls.as_mut(),
            );
        }
        scene.set_show_all_status_bars(prev_status_bars);
        let readback = crate::screenshot::Readback::encode(device, &mut encoder, &texture);
        {
            let _phase = crate::app::guard::enter_phase(crate::app::guard::HangPhase::QueueSubmit);
            queue.submit(std::iter::once(encoder.finish()));
        }
        let read = {
            let _phase = crate::app::guard::enter_phase(crate::app::guard::HangPhase::Readback);
            readback.and_then(|rb| rb.read(device).ok())
        };
        match read {
            Some((_, pixels)) => Snapshot {
                width: size.0,
                height: size.1,
                rgba: pixels.to_rgba8().into_owned(),
            },
            None => {
                let black = M3Thumbnail::black();
                Snapshot {
                    width: size.0,
                    height: size.1,
                    rgba: black.to_rgba(),
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use clap::Parser;
    use mandrake_tag::TagArchive;
    use mandrake_tag::m3::M3MeshTag;
    use mandrake_view::m3::M3GlobalLight;

    pub(in super::super) fn synthetic_m3_map(submesh_w: u16, submesh_h: u16) -> M3Map {
        let cell_count = usize::from(submesh_w) * 32 * usize::from(submesh_h) * 32;
        let cell_bytes = cell_count * 32;
        let mut raw = vec![0u8; M3MeshTag::HEADER_SIZE + cell_bytes];
        raw[0x08..0x0a].copy_from_slice(&submesh_w.to_be_bytes());
        raw[0x0a..0x0c].copy_from_slice(&submesh_h.to_be_bytes());
        raw[0x18..0x1c].copy_from_slice(&(M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
        raw[0x1c..0x20].copy_from_slice(&(cell_bytes as u32).to_be_bytes());
        for i in 0..cell_count {
            let off = M3MeshTag::HEADER_SIZE + i * 32;
            raw[off..off + 2].copy_from_slice(&512i16.to_be_bytes());
        }
        let mut mesh = M3MeshTag::from_bytes(&raw).expect("valid synthetic M3 mesh");
        mesh.mesh.mesh_id = FourCC::new(*b"01yu");
        mesh.header.edge_margins = [4, 6, 4, 6];
        M3Map {
            archive: TagArchive::from_tfl_tags("test", Vec::new()),
            mesh,
            mesh_name: "Synthetic M3".to_owned(),
            light: M3GlobalLight::default(),
            film: None,
            game_dir: PathBuf::new(),
        }
    }

    #[test]
    fn wheel_notches_accumulates_pixel_delta_and_cycles_presets() {
        use winit::dpi::PhysicalPosition;
        use winit::event::{DeviceId, MouseScrollDelta, TouchPhase};

        let args = Args::parse_from(["mandrake", "--game", "myth3"]);
        let mut controls = Controls::default();
        controls.options.mouse_wheel = crate::controls::MouseWheel::CyclePresets;
        let mut app = M3WindowApp::new(args, synthetic_m3_map(2, 1), controls, None, None);
        app.control_groups[0] = vec![10];
        app.control_groups[2] = vec![20];
        app.control_groups[4] = vec![30];

        let send_pixels = |app: &mut M3WindowApp, y: f64| {
            app.window_event(
                &WindowEvent::MouseWheel {
                    device_id: DeviceId::dummy(),
                    delta: MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, y)),
                    phase: TouchPhase::Moved,
                },
                (1280, 960),
            );
        };

        send_pixels(&mut app, 20.0);
        assert_eq!(app.hud_state.active_unit_set, None);

        send_pixels(&mut app, 20.0);
        assert_eq!(app.hud_state.active_unit_set, Some(1));

        send_pixels(&mut app, 40.0);
        assert_eq!(app.hud_state.active_unit_set, Some(3));

        send_pixels(&mut app, -40.0);
        assert_eq!(app.hud_state.active_unit_set, Some(1));

        send_pixels(&mut app, 25.0);
        app.window_event(&WindowEvent::Focused(false), (1280, 960));
        send_pixels(&mut app, 25.0);
        assert_eq!(app.hud_state.active_unit_set, Some(1));
    }

    #[test]
    fn screenshot_notice_comes_from_print_line_not_keypress() {
        let args = Args::parse_from(["mandrake", "--game", "myth3"]);
        let mut app = M3WindowApp::new(
            args,
            synthetic_m3_map(2, 1),
            Controls::default(),
            None,
            None,
        );

        app.handle_key_input(winit::keyboard::KeyCode::F13, ElementState::Pressed, false);
        assert!(app.hud_state.popup.is_none());

        app.print_line("Screenshot saved: test.png");
        let saved = app.hud_state.popup.as_ref().expect("saved popup");
        assert_eq!(saved.title, "Screenshot Saved");

        app.print_line("Screenshot failed: disk full");
        let failed = app.hud_state.popup.as_ref().expect("failed popup");
        assert_eq!(failed.title, "Screenshot Failed");
        assert_eq!(failed.value.as_deref(), Some("disk full"));
    }

    #[test]
    fn shot_info_uses_cli_sampling_name_and_ui_scale() {
        let args = Args::parse_from(["mandrake", "--game", "myth3", "--sampling", "sharp"]);
        let mut app = M3WindowApp::new(
            args,
            synthetic_m3_map(2, 1),
            Controls::default(),
            None,
            None,
        );
        app.ui = UiScale::new(UiScaleMode::Zoom(150), 1920, 1080);

        let info = app.shot_info((1920, 1080));
        assert_eq!(info.sampling, "sharp");
        assert_eq!(info.ui_scale.as_deref(), Some("150"));
    }

    #[test]
    fn m3_frame_budget_tracks_warmup_intervals_and_submit() {
        let mut budget = M3FrameBudget::new(1.0);
        let t0 = Instant::now();
        assert!(!budget.record(t0, 1.0, None));
        budget.record_submit(0.2, 0.3);
        assert!(budget.submit_ms.is_empty());

        let t_warm = t0 + crate::app::frame_budget::WARM_UP;
        assert!(!budget.record(t_warm, 1.5, None));
        budget.record_submit(0.25, 0.35);
        assert_eq!(budget.frame_ms.len(), 1);
        assert_eq!(budget.submit_ms, vec![0.25]);
        assert_eq!(budget.present_ms, vec![0.35]);

        let t_done = t_warm + Duration::from_secs(2);
        assert!(budget.record(t_done, 2.0, None));
        assert!(budget.reported);
    }

    #[test]
    fn key_input_uses_mapped_myth_key_over_physical_code() {
        let args = Args::parse_from(["mandrake", "--game", "myth3"]);
        let mut app = M3WindowApp::new(
            args,
            synthetic_m3_map(2, 1),
            Controls::default(),
            None,
            None,
        );
        let mapped_i = crate::app::input::myth_key(winit::keyboard::KeyCode::KeyI);
        assert!(!app.hud_state.inventory_open);
        app.handle_key_input_with(
            Some(winit::keyboard::KeyCode::KeyQ),
            mapped_i,
            ElementState::Pressed,
            false,
        );
        assert!(app.hud_state.inventory_open);
    }

    #[test]
    fn dev_console_open_suppresses_edge_scroll_hud_cursor_and_active_drags() {
        let mut controls = Controls::default();
        controls.options.enable_mouse_movement = true;
        let args = Args::parse_from(["mandrake", "--game", "myth3"]);
        let mut app = M3WindowApp::new(args, synthetic_m3_map(2, 1), controls, None, None);
        app.size = (1280, 720);
        app.mouse = Some((0.0, 360.0));
        app.middle_drag_last = Some((100.0, 100.0));
        app.hud_left_down = true;
        app.hud_state.selection_box = Some([10.0, 10.0, 50.0, 50.0]);

        app.dev_console.open();
        app.cancel_active_mouse_input();
        app.sync_hud_cursor();

        assert!(app.middle_drag_last.is_none());
        assert!(!app.hud_left_down);
        assert!(app.hud_state.selection_box.is_none());
        assert!(app.hud_state.cursor.is_none());
        assert!(!app.hides_system_cursor());

        let cam_before = app.camera.current_state();
        for _ in 0..8 {
            app.step_observer();
        }
        let cam_after = app.camera.current_state();
        assert_eq!(cam_before.target, cam_after.target);
        assert_eq!(cam_before.yaw, cam_after.yaw);
    }

    #[test]
    fn m3_window_app_game_tick_reports_sim_tick() {
        let args = Args::parse_from(["mandrake", "--game", "myth3"]);
        let mut app = M3WindowApp::new(
            args,
            synthetic_m3_map(2, 1),
            Controls::default(),
            None,
            None,
        );
        assert_eq!(app.game_tick(), Some(0));
        app.sim_tick = 1842;
        assert_eq!(app.game_tick(), Some(1842));
    }
}
