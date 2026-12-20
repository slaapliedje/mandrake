#[cfg(feature = "slow-tests")]
use std::path::PathBuf;
use std::time::Duration;

#[cfg(feature = "slow-tests")]
use mandrake_common::FourCC;
#[cfg(feature = "slow-tests")]
use mandrake_m3_render::M3SelectionTeamKind;
#[cfg(feature = "slow-tests")]
use mandrake_m3_sim::{M3GameOutcome, M3GameOutcomeKind, M3Sim};
#[cfg(feature = "slow-tests")]
use mandrake_rec::m3::{M3Recording, M3Thumbnail};
#[cfg(feature = "slow-tests")]
use mandrake_view::camera::Camera;
use winit::event::{ElementState, WindowEvent};
use winit::keyboard::KeyCode;

#[cfg(feature = "slow-tests")]
use crate::app::game_scene::SceneFrame;
use crate::app::game_scene::{FrameScene, GameScene};
use crate::args::Args;
use crate::clock::Instant;
use crate::command_bar::{
    SELECTION_MODE_ATTACK_GROUND, SELECTION_MODE_NORMAL, SELECTION_MODE_SPECIAL,
};
use crate::controls::{self, ControlAction, Controls};
#[cfg(feature = "slow-tests")]
use crate::headless_render::{Offscreen, headless_device};
#[cfg(feature = "slow-tests")]
use crate::m3_hud::M3ScreenFade;
use crate::m3_hud::{M3_POPUP_ACTION_HOLD_TICKS, M3_POPUP_SPEED_HOLD_TICKS, M3HudAction};
#[cfg(feature = "slow-tests")]
use crate::ui_scale::{UiScale, UiScaleMode};

#[cfg(feature = "slow-tests")]
use super::map::load_m3_map;
#[cfg(feature = "slow-tests")]
use super::recording::M3LiveRecorder;
#[cfg(feature = "slow-tests")]
use super::scene::M3GpuScene;

use clap::Parser;
#[cfg(feature = "slow-tests")]
use mandrake_rec::m3::M3RecordingHeader;

#[cfg(feature = "slow-tests")]
use super::skmd::*;
use super::test_support::*;

use super::game_scene::*;
use super::shell::*;

#[test]
fn m3_window_app_steps_camera_and_handles_focus_and_wheel() {
    let args = Args::parse_from(["mandrake", "--game", "myth3"]);
    let controls = Controls::default();
    let app = M3WindowApp::new(args, test_map(), controls, None, None);
    assert_eq!(app.camera.principal_offset_y, 0.0);
    assert_eq!(app.camera.near, 1.0);
    let mut app = app;
    assert_eq!(app.title(), "Myth III — Test Map (01yu)");
    assert!(!app.wants_exit());

    let initial_origin = app.observer.origin;
    if let Some(key) = crate::app::input::myth_key(KeyCode::KeyW) {
        app.keys.press(key);
    }
    let start = app.last_tick;
    app.tick_to(start + OBSERVER_TICK * 5);
    assert_ne!(app.observer.origin, initial_origin);

    app.wheel_notch(1.0);
    app.window_event(&WindowEvent::Focused(false), (1280, 720));
    assert!(app.mouse.is_none());
    assert_eq!(app.observer.velocity, [0.0; 5]);
    assert!(app.release_gpu());
}

#[test]
fn camera_alpha_and_catch_up_clamp() {
    assert_eq!(camera_alpha(Duration::ZERO), 0.0);
    assert!((camera_alpha(OBSERVER_TICK / 2) - 0.5).abs() < 0.01);
    assert_eq!(camera_alpha(OBSERVER_TICK * 3), 1.0);

    let t0 = Instant::now();
    let t1 = t0 + Duration::from_secs(2);
    let clamped = catch_up_from(t0, t1);
    assert_eq!(t1.saturating_duration_since(clamped), OBSERVER_CATCH_UP);
}

#[test]
fn toggle_fps_display_action_toggles_hud_fps_text() {
    let args = Args::parse_from(["mandrake", "--game", "myth3"]);
    let controls = Controls::default();
    let mut app = M3WindowApp::new(args, test_map(), controls, None, None);
    assert_eq!(app.hud_state.fps_text, None);

    let delete_key = crate::app::input::myth_key(KeyCode::Delete).expect("Delete key");
    let actions = app.controls.actions_for_press(delete_key, &app.keys);
    assert!(
        actions.contains(&ControlAction::ToggleFpsDisplay),
        "expected ForwardDelete to trigger ToggleFpsDisplay, got {actions:?}"
    );

    app.toggle_fps_display();
    assert_eq!(app.hud_state.fps_text.as_deref(), Some("fps: --\r"));

    for f in 0..240u32 {
        app.fps.frame_presented(f * 4);
    }
    app.sync_fps_text();
    let text = app
        .hud_state
        .fps_text
        .as_deref()
        .expect("fps text when enabled");
    assert!(
        text.starts_with("fps: ") && text != "fps: --\r",
        "expected measured fps, got {text:?}"
    );

    app.toggle_fps_display();
    assert_eq!(app.hud_state.fps_text, None);
}

#[test]
fn opens_m3_menus_matches_direct_launch_and_menu_rules() {
    let bare = Args::parse_from(["mandrake", "--game", "myth3"]);
    assert!(opens_m3_menus(&bare));

    let with_replay = Args::parse_from(["mandrake", "--game", "myth3", "--replay", "film.rec"]);
    assert!(!opens_m3_menus(&with_replay));

    let with_mesh = Args::parse_from(["mandrake", "--game", "myth3", "--mesh", "01yu"]);
    assert!(!opens_m3_menus(&with_mesh));

    let with_headless = Args::parse_from(["mandrake", "--game", "myth3", "--headless"]);
    assert!(!opens_m3_menus(&with_headless));

    let with_screenshot =
        Args::parse_from(["mandrake", "--game", "myth3", "--screenshot", "out.png"]);
    assert!(!opens_m3_menus(&with_screenshot));
}

#[cfg(feature = "slow-tests")]
#[test]
fn m3_direct_window_app_has_no_entry_fade() {
    let args = Args::parse_from(["mandrake", "--game", "myth3", "--mute"]);
    let app = M3WindowApp::new(args, test_map(), Controls::default(), None, None);
    assert_eq!(app.entry_fade, None);
    assert_eq!(app.effective_fade(Instant::now()), None);
}

#[test]
fn hud_notifications_fire_for_speed_pause_quicksave_screenshot_and_toggles() {
    let args = Args::parse_from(["mandrake", "--game", "myth3"]);
    let mut app = M3WindowApp::new(args, test_map(), Controls::default(), None, None);
    assert_eq!(app.hud_state.popup, None);

    app.hud_state.subtitle = Some("Hold the line!".to_owned());
    app.hud_state.subtitle_alpha = 255;

    app.adjust_speed(1);
    let p = app.hud_state.popup.as_ref().expect("speed up popup");
    assert_eq!(p.title, "Game Speed");
    assert_eq!(p.value.as_deref(), Some("Double"));
    assert_eq!(p.text_alpha, 255);
    assert_eq!(app.hud_state.subtitle.as_deref(), Some("Hold the line!"));

    for _ in 0..(M3_POPUP_SPEED_HOLD_TICKS + crate::m3_hud::M3_POPUP_FADE_TICKS) {
        app.step_observer();
    }
    assert_eq!(app.hud_state.popup, None);

    app.adjust_speed(-1);
    assert_eq!(
        app.hud_state
            .popup
            .as_ref()
            .and_then(|p| p.value.as_deref()),
        Some("Normal")
    );
    app.adjust_speed(-1);
    assert_eq!(
        app.hud_state
            .popup
            .as_ref()
            .and_then(|p| p.value.as_deref()),
        Some("Half")
    );

    app.apply_hud_action(M3HudAction::TogglePause);
    assert!(app.hud_state.paused);
    assert_eq!(
        app.hud_state.popup.as_ref().map(|p| p.title.as_str()),
        Some("GAME PAUSED")
    );
    for _ in 0..(M3_POPUP_ACTION_HOLD_TICKS + crate::m3_hud::M3_POPUP_FADE_TICKS) {
        app.step_observer();
    }
    assert!(app.hud_state.paused);
    assert_eq!(
        app.hud_state.popup, None,
        "pause popup must still expire while paused"
    );

    app.apply_hud_action(M3HudAction::TogglePause);
    assert!(!app.hud_state.paused);
    assert_eq!(
        app.hud_state.popup.as_ref().map(|p| p.title.as_str()),
        Some("Resume")
    );

    app.apply_hud_action(M3HudAction::ToggleOverheadMap);
    let p = app.hud_state.popup.as_ref().expect("overhead map popup");
    assert_eq!(p.title, "Overhead Map");
    assert_eq!(p.value.as_deref(), Some("OFF"));

    app.apply_hud_action(M3HudAction::ToggleStatusBar);
    let p = app.hud_state.popup.as_ref().expect("status bar popup");
    assert_eq!(p.title, "Status Bar");
    assert_eq!(p.value.as_deref(), Some("ON"));

    app.toggle_fps_display();
    let p = app.hud_state.popup.as_ref().expect("fps popup");
    assert_eq!(p.title, "Frame Rate Debug");
    assert_eq!(p.value.as_deref(), Some("ON"));

    app.notify_quicksave(true);
    let p = app.hud_state.popup.as_ref().expect("quicksave ok popup");
    assert_eq!(p.title, "Quicksave");
    assert_eq!(p.value.as_deref(), Some("Saved"));

    app.notify_quicksave(false);
    let p = app.hud_state.popup.as_ref().expect("quicksave fail popup");
    assert_eq!(p.title, "Quicksave");
    assert_eq!(p.value.as_deref(), Some("Failed"));

    app.notify_screenshot_saved();
    let p = app.hud_state.popup.as_ref().expect("screenshot popup");
    assert_eq!(p.title, "Screenshot Saved");
    assert_eq!(p.value, None);

    app.selected_unit_ids = vec![101, 102, 103];
    app.handle_control_group(0, true);
    let p = app.hud_state.popup.as_ref().expect("preset popup");
    assert_eq!(p.title, "Created Preset 1");
    assert_eq!(p.value.as_deref(), Some("3 Units"));
}

#[test]
fn m3_escape_opens_pause_on_first_press_and_cancels_targeting_modes() {
    let args = Args::parse_from(["mandrake", "--game", "myth3"]);
    let mut app = M3WindowApp::new(args, test_map(), Controls::default(), None, None);
    app.managed_by_menus = true;
    let unit_a = make_monster(1, 30 * 512, 30 * 512, 0, true, *b"warr");
    let unit_b = make_monster(2, 32 * 512, 30 * 512, 0, true, *b"warr");
    app.latest_snapshot = Some(test_snapshot(vec![unit_a, unit_b]));

    app.selected_unit_ids.clear();
    app.handle_key_input(KeyCode::Escape, ElementState::Pressed, false);
    app.handle_key_input(KeyCode::Escape, ElementState::Released, false);
    assert_eq!(
        app.take_pending_menu_overlay(),
        Some(M3OverlayRequest::Pause),
        "first ESC with no units selected must open Pause"
    );

    app.selected_unit_ids = vec![1, 2];
    app.handle_key_input(KeyCode::Escape, ElementState::Pressed, false);
    app.handle_key_input(KeyCode::Escape, ElementState::Released, false);
    assert_eq!(
        app.take_pending_menu_overlay(),
        Some(M3OverlayRequest::Pause),
        "first ESC with units selected in normal mode must open Pause"
    );
    assert_eq!(
        app.selected_unit_ids,
        vec![1, 2],
        "ESC must not clear unit selection"
    );

    app.selection_machine.context.selection_mode = SELECTION_MODE_ATTACK_GROUND;
    app.sync_console_prompt();
    assert!(app.hud_state.console_prompt.is_some());
    app.handle_key_input(KeyCode::Escape, ElementState::Pressed, false);
    assert_eq!(
        app.selection_machine.context.selection_mode, SELECTION_MODE_NORMAL,
        "first ESC in attack-ground mode must cancel targeting"
    );
    assert_eq!(app.hud_state.console_prompt, None);
    assert_eq!(app.take_pending_menu_overlay(), None);
    app.handle_key_input(KeyCode::Escape, ElementState::Pressed, true);
    assert_eq!(
        app.take_pending_menu_overlay(),
        None,
        "held ESC repeat must not immediately open Pause"
    );
    app.handle_key_input(KeyCode::Escape, ElementState::Released, false);
    app.handle_key_input(KeyCode::Escape, ElementState::Pressed, false);
    app.handle_key_input(KeyCode::Escape, ElementState::Released, false);
    assert_eq!(
        app.take_pending_menu_overlay(),
        Some(M3OverlayRequest::Pause),
        "subsequent ESC after cancelling attack-ground must open Pause"
    );

    app.selection_machine.context.selection_mode = SELECTION_MODE_SPECIAL;
    app.hud_state.active_bottom_button = Some(7);
    app.sync_console_prompt();
    app.handle_key_input(KeyCode::Escape, ElementState::Pressed, false);
    app.handle_key_input(KeyCode::Escape, ElementState::Released, false);
    assert_eq!(
        app.selection_machine.context.selection_mode, SELECTION_MODE_NORMAL,
        "first ESC in special targeting mode must cancel targeting"
    );
    assert_eq!(app.take_pending_menu_overlay(), None);
    app.handle_key_input(KeyCode::Escape, ElementState::Pressed, false);
    app.handle_key_input(KeyCode::Escape, ElementState::Released, false);
    assert_eq!(
        app.take_pending_menu_overlay(),
        Some(M3OverlayRequest::Pause),
        "subsequent ESC after cancelling special targeting must open Pause"
    );

    app.apply_hud_action(M3HudAction::TogglePause);
    assert_eq!(
        app.take_pending_menu_overlay(),
        Some(M3OverlayRequest::Pause),
        "HUD pause action in menu-managed mode must request Pause overlay"
    );
}

#[test]
fn caps_lock_toggles_status_bars_and_ignores_repeats_and_options() {
    let args = Args::parse_from(["mandrake", "--game", "myth3"]);
    let mut app = M3WindowApp::new(args, test_map(), Controls::default(), None, None);
    assert!(!app.show_all_status_bars());
    assert!(!app.shot_info(app.size).caps_lock);

    app.handle_key_input(KeyCode::CapsLock, ElementState::Pressed, false);
    assert!(app.show_all_status_bars());
    assert!(app.shot_info(app.size).caps_lock);

    app.handle_key_input(KeyCode::CapsLock, ElementState::Pressed, true);
    assert!(
        app.show_all_status_bars(),
        "key repeat on CapsLock must not toggle status bars"
    );

    app.handle_key_input(KeyCode::CapsLock, ElementState::Released, false);
    assert!(
        app.show_all_status_bars(),
        "releasing CapsLock must keep status bars latched on"
    );

    app.controls.options.caps_lock = controls::CapsLock::HealthBars;
    assert!(app.show_all_status_bars());

    app.controls.options.caps_lock = controls::CapsLock::Ignored;
    assert!(!app.show_all_status_bars());

    app.controls.options.caps_lock = controls::CapsLock::SelectionBoxes;
    app.handle_key_input(KeyCode::CapsLock, ElementState::Pressed, false);
    assert!(!app.show_all_status_bars());
    assert!(!app.shot_info(app.size).caps_lock);

    let cli_args = Args::parse_from(["mandrake", "--game", "myth3", "--caps-lock"]);
    let cli_app = M3WindowApp::new(cli_args, test_map(), Controls::default(), None, None);
    assert!(cli_app.show_all_status_bars());
}

#[cfg(not(target_arch = "wasm32"))]
fn synthetic_network_map_and_sim(
    header: mandrake_rec::m3::M3RecordingHeader,
) -> (super::map::M3Map, mandrake_m3_sim::M3Sim) {
    use mandrake_common::FourCC;
    use mandrake_tag::TagArchive;
    use mandrake_tag::m3::M3MeshTag;
    use mandrake_tag::tfl::GorTagHeader;
    use mandrake_view::m3::M3GlobalLight;

    let mesh_id = header.mesh_tag_id;
    let cell_bytes = 1024 * 32;
    let mut raw = vec![0u8; M3MeshTag::HEADER_SIZE + cell_bytes];
    raw[0x08..0x0a].copy_from_slice(&1u16.to_be_bytes());
    raw[0x0a..0x0c].copy_from_slice(&1u16.to_be_bytes());
    raw[0x18..0x1c].copy_from_slice(&(M3MeshTag::HEADER_SIZE as u32).to_be_bytes());
    raw[0x1c..0x20].copy_from_slice(&(cell_bytes as u32).to_be_bytes());
    let mut mesh = M3MeshTag::from_bytes(&raw).expect("valid minimal M3 mesh");
    mesh.mesh.mesh_id = mesh_id;

    let tag_header = GorTagHeader {
        name: "test".to_owned(),
        name_bytes: [0u8; 32],
        group: FourCC(*b"mesh"),
        id: mesh_id,
        reserved: 0,
        version: 1,
        unknown_2c: 0,
        flags: 0,
        offset: 0,
        size: raw.len() as u32,
        user_data: 0,
    };
    let archive = TagArchive::from_tfl_tags("test", vec![(tag_header, raw)]);
    let sim = mandrake_m3_sim::M3Sim::new_network(&archive, header).expect("synthetic network sim");
    let map = super::map::M3Map {
        archive,
        mesh,
        mesh_name: "Test Net Map".to_owned(),
        light: M3GlobalLight::default(),
        film: None,
        game_dir: std::path::PathBuf::new(),
    };
    (map, sim)
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn network_render_alpha_ramps_per_sim_step_and_clamps_on_stall() {
    let net = super::net::M3NetWindow::new_test_host(mandrake_common::FourCC(*b"01yu"));
    let (map, sim) = synthetic_network_map_and_sim(net.play.header.clone());
    let args = Args::parse_from(["mandrake", "--game", "myth3", "--mute"]);
    let mut app = M3WindowApp::new_network(
        args,
        map,
        sim,
        Box::new(net),
        Controls::default(),
        None,
        None,
    );

    let t0 = app.last_tick;
    assert_eq!(app.net_sim_step_at, None);
    assert_eq!(app.render_alpha, 1.0);

    app.tick_to(t0 + OBSERVER_TICK / 2);
    assert_eq!(app.net_sim_step_at, None);
    assert_eq!(app.render_alpha, 1.0);

    app.tick_to(t0 + OBSERVER_TICK);
    assert_eq!(app.sim_tick, 0);
    assert_eq!(app.net_sim_step_at, None);
    assert_eq!(app.render_alpha, 1.0);

    {
        let net = app.net.as_mut().expect("network window");
        net.play.core_mut().started = true;
        net.play.net.horizon = 5;
    }

    let t_step1 = t0 + OBSERVER_TICK * 2;
    app.tick_to(t_step1);
    assert_eq!(app.sim_tick, 1);
    assert_eq!(app.prev_snapshot.as_ref().map(|s| s.tick), Some(0));
    assert_eq!(app.latest_snapshot.as_ref().map(|s| s.tick), Some(1));
    assert_eq!(app.net_sim_step_at, Some(t_step1));
    assert_eq!(app.render_alpha, 0.0);

    app.tick_to(t_step1 + OBSERVER_TICK / 4);
    let a1 = app.render_alpha;
    app.tick_to(t_step1 + OBSERVER_TICK / 2);
    let a2 = app.render_alpha;
    app.tick_to(t_step1 + OBSERVER_TICK * 3 / 4);
    let a3 = app.render_alpha;
    assert_eq!(app.sim_tick, 1);
    assert!((a1 - 0.25).abs() < 0.02, "expected ~0.25, got {a1}");
    assert!((a2 - 0.50).abs() < 0.02, "expected ~0.50, got {a2}");
    assert!((a3 - 0.75).abs() < 0.02, "expected ~0.75, got {a3}");
    assert!(a1 < a2 && a2 < a3);

    app.net.as_mut().expect("network window").play.net.horizon = 1;
    app.tick_to(t_step1 + OBSERVER_TICK + Duration::from_millis(5));
    assert_eq!(app.sim_tick, 1);
    assert_eq!(app.net_sim_step_at, Some(t_step1));
    assert_eq!(
        app.render_alpha, 1.0,
        "stall across observer tick must clamp render_alpha at 1.0 instead of wrapping"
    );

    app.tick_to(t_step1 + OBSERVER_TICK * 2 + Duration::from_millis(12));
    assert_eq!(app.sim_tick, 1);
    assert_eq!(app.render_alpha, 1.0);

    app.finish();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn network_multi_tick_catchup_sets_prev_snapshot_to_penultimate_tick() {
    let mut net = super::net::M3NetWindow::new_test_host(mandrake_common::FourCC(*b"01yu"));
    let (_, mut direct_sim) = synthetic_network_map_and_sim(net.play.header.clone());
    net.play.core_mut().started = true;

    net.play.net.horizon = 5;
    let single = net.frame(&mut direct_sim, 1);
    assert_eq!(single.stepped, 1);
    assert_eq!(direct_sim.tick, 1);
    assert!(
        single.penultimate_snapshot.is_none(),
        "single-tick frame must not capture a redundant penultimate snapshot"
    );

    net.play.net.horizon = 9;
    let multi = net.frame(&mut direct_sim, 1);
    assert_eq!(multi.stepped, 3);
    assert_eq!(direct_sim.tick, 4);
    assert_eq!(
        multi.penultimate_snapshot.as_ref().map(|s| s.tick),
        Some(3),
        "multi-tick catch-up must capture tick - 1 before the final body"
    );
    net.leave();

    let net = super::net::M3NetWindow::new_test_host(mandrake_common::FourCC(*b"01yu"));
    let (map, sim) = synthetic_network_map_and_sim(net.play.header.clone());
    let args = Args::parse_from(["mandrake", "--game", "myth3", "--mute"]);
    let mut app = M3WindowApp::new_network(
        args,
        map,
        sim,
        Box::new(net),
        Controls::default(),
        None,
        None,
    );

    let t0 = app.last_tick;
    {
        let net = app.net.as_mut().expect("network window");
        net.play.core_mut().started = true;
        net.play.net.horizon = 5;
    }
    let t_step1 = t0 + OBSERVER_TICK;
    app.tick_to(t_step1);
    assert_eq!(app.sim_tick, 1);
    assert_eq!(app.prev_snapshot.as_ref().map(|s| s.tick), Some(0));
    assert_eq!(app.latest_snapshot.as_ref().map(|s| s.tick), Some(1));

    app.net.as_mut().expect("network window").play.net.horizon = 10;
    let t_catchup = t_step1 + OBSERVER_TICK;
    let offset = Duration::from_millis(5);
    app.tick_to(t_catchup + offset);
    assert_eq!(app.sim_tick, 5);
    assert_eq!(app.prev_snapshot.as_ref().map(|s| s.tick), Some(4));
    assert_eq!(app.latest_snapshot.as_ref().map(|s| s.tick), Some(5));
    assert_eq!(app.net_sim_step_at, Some(t_catchup));
    assert!(
        (app.render_alpha - camera_alpha(offset)).abs() < 1e-4,
        "expected alpha {}, got {}",
        camera_alpha(offset),
        app.render_alpha
    );

    app.finish();
}

fn synthetic_m3_monolith_bytes(archive_type: i16, name: &str, checksum: u32) -> Vec<u8> {
    let header = mandrake_tag::SBMonoHeader {
        r#type: archive_type,
        version: 1,
        name: mandrake_tag::encode_c_string(name),
        description: [0; 64],
        entry_tag_count: 0,
        tag_list_count: 0,
        checksum: checksum.to_be_bytes(),
        flags: 0,
        size: mandrake_tag::SBMonoHeader::SIZE as u32,
        header_checksum: [0; 4],
        padding: [0; 4],
        signature: mandrake_tag::SBMonoHeader::SIG_DNG2,
    };
    mandrake_tag::write_monolith(&header, &[], &[]).expect("write synthetic monolith")
}

#[test]
fn m3_plugins_reports_mounted_archive_and_film_checksums() {
    use crate::dev_console::{DevConsoleHost, PluginInfo};

    let unmounted_args =
        Args::parse_from(["mandrake", "--game", "myth3", "--plugin", "MissingMod"]);
    let empty_app = M3WindowApp::new(unmounted_args, test_map(), Controls::default(), None, None);
    assert!(empty_app.plugins().is_empty());

    let vfs = mandrake_common::MemoryVfs::new();
    vfs.insert(
        "m3/tags/small.tag",
        synthetic_m3_monolith_bytes(3, "small", 0x1111_1111),
    );
    vfs.insert(
        "m3/plugins/ffPatch.tag",
        synthetic_m3_monolith_bytes(mandrake_tag::tag_files::TYPE_PATCH, "ffPatch", 0x2222_2222),
    );
    vfs.insert(
        "m3/plugins/WolfPack.tag",
        synthetic_m3_monolith_bytes(
            mandrake_tag::tag_files::TYPE_PLUGIN,
            "Wolf Pack",
            0xdead_beef,
        ),
    );
    vfs.insert(
        "m3/plugins/UnnamedArena.tag",
        synthetic_m3_monolith_bytes(mandrake_tag::tag_files::TYPE_PLUGIN, "", 0xcafe_babe),
    );

    let base = mandrake_tag::TagArchive::open(&vfs, "m3/tags/small.tag").unwrap();
    let patch = mandrake_tag::TagArchive::open(&vfs, "m3/plugins/ffPatch.tag").unwrap();
    let p1 = mandrake_tag::TagArchive::open(&vfs, "m3/plugins/WolfPack.tag").unwrap();
    let p2 = mandrake_tag::TagArchive::open(&vfs, "m3/plugins/UnnamedArena.tag").unwrap();
    let mut map = test_map();
    map.archive = base.with_overrides(vec![patch, p1, p2]);
    map.film = Some(mandrake_rec::m3::M3Recording {
        header: mandrake_rec::m3::M3RecordingHeader {
            name: "replay".to_owned(),
            tag_type: mandrake_rec::m3::M3RecordingHeader::TAG_TYPE,
            tag_id: mandrake_common::FourCC::new(*b"01yu"),
            version: 3,
            sub_version: 0,
            commands_offset: mandrake_rec::m3::M3RecordingHeader::FIXED_HEADER_SIZE as u32,
            end_tick: 1,
            mode: 2,
            game_type: 13,
            game_options_flags: 0,
            time_limit: 0,
            mesh_tag_id: mandrake_common::FourCC::new(*b"01yu"),
            difficulty: 2,
            max_players: 16,
            team_size: -1,
            initial_seed: 1,
            planning_time: 0,
            local_player: 0,
            timestamp: String::new(),
            active_plugins: vec![
                mandrake_rec::header::PluginInfo {
                    name: "WolfPack.tag".to_owned(),
                    url: String::new(),
                    checksum: 0xdead_beef,
                },
                mandrake_rec::header::PluginInfo {
                    name: "ExtraReplayMod.tag".to_owned(),
                    url: String::new(),
                    checksum: 0x1357_2468,
                },
            ],
            players: Vec::new(),
            thumbnail: None,
            monster_initializers: Vec::new(),
        },
        tick_commands: Vec::new(),
    });

    let replay_args = Args::parse_from(["mandrake", "--game", "myth3"]);
    let app = M3WindowApp::new(replay_args, map, Controls::default(), None, None);
    assert_eq!(
        app.plugins(),
        vec![
            PluginInfo {
                name: "Wolf Pack".to_owned(),
                checksum: 0xdead_beef,
            },
            PluginInfo {
                name: "UnnamedArena.tag".to_owned(),
                checksum: 0xcafe_babe,
            },
            PluginInfo {
                name: "ExtraReplayMod.tag".to_owned(),
                checksum: 0x1357_2468,
            },
        ]
    );
}

#[test]
fn m3_confined_cursor_on_leave_gates_fullscreen_focus_console_and_overlays() {
    let args = Args::parse_from(["mandrake", "--game", "myth3"]);
    let mut controls = Controls::default();
    controls.options.confine_cursor = true;
    let mut app = M3WindowApp::new(args, test_map(), controls, None, None);
    app.size = (1920, 1080);
    app.mouse = Some((3.0, 500.0));

    assert_eq!(app.confined_cursor_on_leave(true), Some((0.0, 500.0)));
    assert_eq!(app.confined_cursor_on_leave(false), None);

    app.controls.options.confine_cursor = false;
    assert_eq!(app.confined_cursor_on_leave(true), None);
    app.controls.options.confine_cursor = true;

    app.window_event(&WindowEvent::Focused(false), (1920, 1080));
    app.mouse = Some((3.0, 500.0));
    assert_eq!(app.confined_cursor_on_leave(true), None);
    app.window_event(&WindowEvent::Focused(true), (1920, 1080));
    assert_eq!(app.confined_cursor_on_leave(true), Some((0.0, 500.0)));

    app.dev_console.open();
    assert_eq!(app.confined_cursor_on_leave(true), None);
    app.dev_console.close();

    app.suppress_hud_cursor = true;
    assert_eq!(app.confined_cursor_on_leave(true), None);
    app.suppress_hud_cursor = false;

    app.pending_menu_overlay = Some(M3OverlayRequest::Pause);
    assert_eq!(app.confined_cursor_on_leave(true), None);
}
