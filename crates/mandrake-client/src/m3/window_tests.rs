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
