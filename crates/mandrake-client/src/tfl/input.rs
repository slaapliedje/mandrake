use crate::{tfl_input, tfl_live, tfl_menu};

use super::scene::TflScene;
use crate::app::input::ModelessRoute;
use crate::app::shell_game::LoadFlow;
use crate::controls::{ControlAction, Controls, HeldKeys};
use crate::object_history::FRACTION_ONE;
use crate::tfl_game::TflReplay;
use crate::tfl_hud::{BarButton, TflHud, TflHudView};
use crate::tfl_map::TflMap;
use crate::tfl_objects::TFL_CELL_SIZE;
use crate::ui_scale::UiScale;
use mandrake_dialogs::canvas::CanvasFit;
use mandrake_session::UiEvent;
use mandrake_view::camera::Camera;
use mandrake_view::camera::ObserverController;

use tfl_menu::dialogs::{CANVAS, TflQuitDialog};
use tracing::{debug, info};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};

use super::game_scene::*;
use super::shell::*;

#[derive(Default)]
pub(super) struct Mouse {
    pub(super) cursor: (i32, i32),
    pub(super) left: bool,
    pub(super) right: bool,
    pub(super) left_pressed: bool,
    pub(super) right_pressed: bool,
    pub(super) actions: crate::selection_input::ActionBuilder,
    pub(super) press_cursor: Option<(i32, i32)>,
    pub(super) shift: bool,
    pub(super) alt: bool,
    pub(super) option: bool,
    pub(super) control: bool,
    pub(super) attack_ground: bool,
    pub(super) recall_preset: bool,
    pub(super) number: Option<usize>,
    pub(super) center_held: bool,
    pub(super) overhead_map: bool,
}

pub(crate) const TFL_MOVE: crate::camera_control::MoveRules = crate::camera_control::MoveRules {
    line: 0x40,
    far: 0xf00,
    maxz: false,
    at_least_one: false,
    cell_shift: 10,
    arctangent: mandrake_tfl_sim::trig::arctangent,
};

#[derive(Debug)]
pub(super) struct ObmoCamera {
    pub(super) movement: Option<crate::camera_control::MoveBlock>,
    pub(super) tracking: mandrake_tfl_sim::tracking::Tracking,
    pub(super) random: mandrake_common::LocalRandom,
    pub(super) tracked_tick: Option<u32>,
}

impl Default for ObmoCamera {
    fn default() -> Self {
        Self {
            movement: None,
            tracking: Default::default(),
            random: mandrake_common::LocalRandom::new(0),
            tracked_tick: None,
        }
    }
}

impl ObmoCamera {
    #[cfg(all(test, feature = "slow-tests"))]
    pub(super) fn moving(&self) -> bool {
        self.movement.is_some_and(|b| !b.done())
    }

    pub(super) fn consume(
        &mut self,
        sim: &mut mandrake_tfl_sim::TflSim,
        observer: &ObserverController,
        cells: (i32, i32),
    ) {
        use mandrake_tfl_sim::procs::CameraMoveTarget;
        for event in sim.take_camera_movements() {
            let view = TflHudView::of_observer(observer.origin, observer.yaw, cells);
            let from = crate::camera_control::ObserverLocation {
                point: view.observer,
                facing: view.facing,
            };
            let (to, facing) = match event.target {
                CameraMoveTarget::Point { point, facing } => (point, facing),
                CameraMoveTarget::Monster { position, .. } => {
                    crate::camera_control::subject_target_as(from, position, cells, &TFL_MOVE)
                }
            };
            let mv = mandrake_sim::camera_actions::CameraMove {
                target: mandrake_sim::camera_actions::CameraTarget::Point { point: to, facing },
                line: event.line,
                angu: event.angu,
                time: event.time,
                maxz: false,
            };
            let block = crate::camera_control::MoveBlock::start_as(
                from,
                (observer.zoom * 65536.0) as i32,
                to,
                facing,
                &mv,
                &TFL_MOVE,
            );
            println!(
                "TFL game: obmo {} at tick {}: the camera to {to:?} facing {facing:#x} in {} ticks",
                event.identifier, event.tick, block.duration
            );
            self.movement = Some(block);
        }
    }

    pub(super) fn flags(replay: Option<&TflReplay>, live: bool) -> u16 {
        replay.and_then(TflReplay::sim).map_or(0, |s| {
            if live {
                s.camera_control_flags
            } else {
                s.camera_control_flags & crate::camera_control::FLAG_TRACK
            }
        })
    }

    pub(super) fn control(
        &mut self,
        flags: u16,
        observer: &mut ObserverController,
        map: &TflMap,
        tick: u32,
    ) -> u16 {
        use crate::camera_control::{FLAG_LOCK, FLAG_MOVE};
        if flags == FLAG_LOCK {
        } else if flags & FLAG_MOVE != 0 && self.step(observer, map, tick) {
            return 0;
        }
        flags
    }

    pub(super) fn track_poll(
        &mut self,
        sim: &mandrake_tfl_sim::TflSim,
        speed: i32,
        observer: &mut ObserverController,
        map: &TflMap,
        axes: &mut mandrake_view::camera::myth_observer::ObserverAxes,
    ) {
        use mandrake_tfl_sim::tracking::TrackingPoll;
        match self.tracking.poll(sim, speed) {
            TrackingPoll::Hold => {}
            TrackingPoll::Move { dx, dy } => {
                let cells = (
                    map.tfl_mesh.cell_width as i32,
                    map.tfl_mesh.cell_height as i32,
                );
                let view = TflHudView::of_observer(observer.origin, observer.yaw, cells);
                let to = (
                    view.observer.0 + i32::from(dx),
                    view.observer.1 + i32::from(dy),
                );
                if to != view.observer {
                    place_observer(observer, map, to, view.facing);
                }
            }
            TrackingPoll::Turn { left } => axes.orbit_left = if left { 1.0 } else { -1.0 },
        }
    }

    pub(super) fn step(
        &mut self,
        observer: &mut ObserverController,
        map: &TflMap,
        _tick: u32,
    ) -> bool {
        let Some(b) = self.movement.as_mut() else {
            return true;
        };
        let cells = (
            map.tfl_mesh.cell_width as i32,
            map.tfl_mesh.cell_height as i32,
        );
        let own = TflHudView::of_observer(observer.origin, observer.yaw, cells).facing;
        let step = b.advance();
        place_observer(observer, map, step.point, step.facing.unwrap_or(own));
        observer.zoom = step.zoom as f32 / 65536.0;
        let over = b.done();
        if over {
            println!(
                "TFL game: obmo move over: point {:?} facing {:#x} zoom {} height {} pitch {}",
                step.point,
                step.facing.unwrap_or(own),
                observer.zoom,
                observer.origin[1],
                observer.base_elevation
            );
        }
        over
    }
}

pub(super) fn centre_observer_on(observer: &mut ObserverController, map: &TflMap, point: [i32; 3]) {
    let cells = (
        map.tfl_mesh.cell_width as i32,
        map.tfl_mesh.cell_height as i32,
    );
    let view = TflHudView::of_observer(observer.origin, observer.yaw, cells);
    let (to, facing) = mandrake_tfl_sim::tracking::centre_observer(point, view.observer, cells);
    place_observer(observer, map, to, facing);
}

pub(super) fn track(game: &mut GameView) {
    let GameView {
        obmo,
        scene,
        replay,
        observer,
        map,
        ..
    } = game;
    let Some(sim) = replay.as_mut().and_then(TflReplay::sim_mut) else {
        return;
    };
    let events = sim.take_interest_events();
    let sim: &mandrake_tfl_sim::TflSim = sim;
    let ObmoCamera {
        tracking,
        random: own,
        tracked_tick,
        ..
    } = obmo;
    let random = match scene.as_mut() {
        Some(s) => s.local_random_mut(),
        None => own,
    };
    let mut draw = |_site: u32| random.next_u16();
    let flags = sim.camera_control_flags;
    let mut asks = Vec::new();
    let last = match *tracked_tick {
        Some(t) => t,
        None => {
            asks.extend(tracking.new_map(flags, sim, &mut draw));
            sim.tick
        }
    };
    for e in &events {
        if let Some(a) = tracking.event(e, &mut draw) {
            tracing::debug!(
                "TFL game: tracking: tick {} object {} (interest {}, site {:#x})",
                e.tick,
                e.object,
                e.interest,
                e.site
            );
            asks.push(a);
        }
    }
    *tracked_tick = Some(sim.tick);
    if flags & crate::camera_control::FLAG_TRACK != 0 {
        let ticks = sim.tick.saturating_sub(last) as i32;
        let before = tracking.object;
        let chosen = tracking.update(ticks, sim, &mut draw);
        if !chosen.is_empty() {
            tracing::debug!(
                "TFL game: tracking: tick {} chose object {} (was {before}, interest {})",
                sim.tick,
                tracking.object,
                tracking.interest
            );
        }
        asks.extend(chosen);
    }
    for mandrake_tfl_sim::tracking::ObserverRequest::Center(p) in asks {
        centre_observer_on(observer, map, p);
    }
}

pub(super) fn eye_behind((x, y): (i32, i32), facing: u16) -> (i32, i32) {
    let trig = mandrake_tfl_sim::trig::trig();
    let i = ((i32::from(facing.wrapping_add(0x8000)) + 0x20) >> 6 & 0x3ff) as usize;
    (
        ((i32::from(trig.cosine[i]) * 0x1880) >> 14) + x,
        ((i32::from(trig.sine[i]) * 0x1880) >> 14) + y,
    )
}

pub(super) fn place_observer(
    observer: &mut ObserverController,
    map: &TflMap,
    (ex, ey): (i32, i32),
    f: u16,
) {
    let cells = (map.tfl_mesh.cell_width, map.tfl_mesh.cell_height);
    let per = crate::tfl_objects::WORLD_PER_RENDER_UNIT;
    let half = |c: u32| c as f32 * crate::tfl_objects::TFL_CELL_SIZE * 0.5;
    observer.origin[0] = half(cells.0) - ex as f32 / per;
    observer.origin[2] = ey as f32 / per - half(cells.1);
    observer.yaw = (f32::from(f) / 65536.0 * std::f32::consts::TAU + std::f32::consts::FRAC_PI_2)
        .rem_euclid(std::f32::consts::TAU);
    observer.velocity = [0.0; 5];
}

pub(super) fn center_observer(
    observer: &mut mandrake_view::camera::ObserverController,
    map: &crate::tfl_map::TflMap,
    (x, y): (i32, i32),
) {
    let edge = |o: usize| {
        map.tag(b"mesh", map.mesh.mesh_id)
            .and_then(|d| {
                d.get(o..o + 2)
                    .map(|b| i32::from(i16::from_be_bytes([b[0], b[1]])))
            })
            .unwrap_or(0)
    };
    let (top, left, bottom, right) = (edge(0x74), edge(0x76), edge(0x78), edge(0x7a));
    let (w, h) = (
        map.tfl_mesh.cell_width as i32,
        map.tfl_mesh.cell_height as i32,
    );
    let facing =
        crate::tfl_hud::TflHudView::of_observer(observer.origin, observer.yaw, (w, h)).facing;
    let eye = |f: u16| eye_behind((x, y), f);
    let inside = |(ex, ey): (i32, i32)| {
        left <= ex >> 10 && ex >> 10 < w - right && top <= ey >> 10 && ey >> 10 < h - bottom
    };
    let mut turn = 0i32;
    let placed = loop {
        let f = facing.wrapping_add(turn as u16);
        if inside(eye(f)) {
            break (eye(f), f);
        }
        turn = if turn > 0 {
            -turn - 0x800
        } else if turn < 0 {
            -turn
        } else {
            -0x800
        };
        if turn < -0x8000 {
            let at = (
                x.clamp(left * 0x400, (w - right).max(left) * 0x400),
                y.clamp(top * 0x400, (h - bottom).max(top) * 0x400),
            );
            break (at, mandrake_tfl_sim::trig::arctangent(x - at.0, y - at.1));
        }
    };
    let (eye, f) = placed;
    place_observer(observer, map, eye, f);
    crate::camera_control::reset_height_and_pitch(observer);
    observer.zoom = observer.zoom.min(0.0);
}

pub(crate) fn place_camera_at(map: &TflMap, observer: &ObserverController, camera: &mut Camera) {
    let mesh = &map.mesh;
    let half_w = mesh.cell_width as f32 * TFL_CELL_SIZE * 0.5;
    let half_d = mesh.cell_height as f32 * TFL_CELL_SIZE * 0.5;
    observer.apply_to(camera, |x, z| {
        mesh.terrain_height_at((half_w - x) / TFL_CELL_SIZE, (z + half_d) / TFL_CELL_SIZE)
    });
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn center_selection(
    sim: &mandrake_tfl_sim::TflSim,
    selected: &[usize],
    camera: &Camera,
    size: (u32, u32),
    control: &mut crate::camera_control::CameraControl,
    observer: &mut ObserverController,
    map: &TflMap,
    in_view_test: bool,
) -> bool {
    let cells = (map.tfl_mesh.cell_width, map.tfl_mesh.cell_height);
    let frame = super::scene::world_frame(cells);
    let state = control.observer(observer, frame);
    let Some(point) = tfl_input::selection_focus(
        sim,
        selected,
        state.zoom_factor(),
        in_view_test.then_some((camera, size, cells)),
    ) else {
        return false;
    };
    let angle = state.location().facing.wrapping_sub(0x8000);
    control.set_observer_focus(
        point,
        angle,
        crate::camera_control::view_slope(size.0, size.1.max(1)),
        sim.tick as i32,
        observer,
        frame,
    );
    println!(
        "TFL game: center selection on {point:?}: observer origin {:?} yaw {}",
        observer.origin, observer.yaw
    );
    true
}

pub(super) fn feed_mouse(mouse: &mut Mouse, event: &WindowEvent) {
    match event {
        WindowEvent::CursorMoved { position, .. } => {
            mouse.cursor = (position.x.floor() as i32, position.y.floor() as i32);
        }
        WindowEvent::MouseInput { state, button, .. } => {
            let left = match button {
                MouseButton::Left => true,
                MouseButton::Right => false,
                _ => return,
            };
            if *state == ElementState::Pressed {
                mouse.press(left);
            } else if left {
                mouse.left = false;
            } else {
                mouse.right = false;
            }
        }
        WindowEvent::ModifiersChanged(m) => {
            mouse.shift = m.state().shift_key();
            mouse.alt = m.state().alt_key();
        }
        _ => {}
    }
}

impl Mouse {
    pub(super) fn action(&mut self, time: u64, size: (u32, u32)) -> tfl_input::MouseAction {
        let cursor = self.press_cursor.take().unwrap_or(self.cursor);
        let clamp = |v: i32, size: u32| v.clamp(0, size.saturating_sub(1) as i32) as i16;
        let poll = crate::selection_input::PollState {
            cursor: (clamp(cursor.0, size.0), clamp(cursor.1, size.1)),
            left: self.left || self.left_pressed,
            right: self.right || self.right_pressed,
            alt: self.alt,
            option: self.option,
            control: self.control,
            shift: self.shift,
            clear_selection: false,
            attack_ground: self.attack_ground,
        };
        let a = tfl_input::MouseAction {
            recall_preset: self.recall_preset,
            number: self.number,
            center_held: self.center_held,
            ..tfl_input::MouseAction::polled(&mut self.actions, time, poll)
        };
        self.left_pressed = false;
        self.right_pressed = false;
        a
    }

    pub(super) fn press(&mut self, left: bool) {
        self.press_cursor = Some(self.cursor);
        if left {
            self.left = true;
            self.left_pressed = true;
        } else {
            self.right = true;
            self.right_pressed = true;
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct KeyIn<'a> {
    pub(super) pressed: bool,
    pub(super) repeat: bool,
    pub(super) text: Option<&'a str>,
}

pub(super) fn net_quit_dialog(host: bool) -> mandrake_session::Paused {
    mandrake_session::Paused {
        network: Some(mandrake_session::screen::NetPause {
            originator: host,
            rehost_items: false,
            can_rehost: false,
        }),
        ..mandrake_session::Paused::default()
    }
}

pub(super) type BarMouse<'a> = (&'a mut GameView, (i32, i32), (i32, i32));

pub(super) fn display_chat_press(
    hud: &mut TflHud,
    controls: &crate::controls::Controls,
    keys: &HeldKeys,
    key: crate::controls::MythKey,
    caps_lock: bool,
) {
    let held = controls.is_held(ControlAction::DisplayChat, keys);
    let shift_up = key == crate::controls::MythKey(0x48) && keys.modifiers().shift;
    let caps = caps_lock && controls.options.caps_lock == crate::controls::CapsLock::ChatBacklog;
    hud.display_chat_action(held, shift_up, caps);
}

pub(super) fn press_now(game: &mut GameView, action: ControlAction, shift: bool) -> bool {
    match action {
        ControlAction::GameSpeedDown | ControlAction::GameSpeedUp
            if game.live.as_ref().is_some_and(|l| l.game.is_net()) => {}
        ControlAction::GameSpeedDown | ControlAction::GameSpeedUp => {
            if let Some(index) = game
                .speed
                .adjust(action == ControlAction::GameSpeedUp, shift)
            {
                info!("Game speed: {}/256 (index {index})", game.speed.speed());
                if let Some(hud) = game.hud.as_mut() {
                    hud.show_speed_popup(index, game.speed.polls());
                }
                game.sync_replay_theater_playback();
            }
        }
        ControlAction::ToggleReplayHud => {
            game.toggle_replay_hud();
        }
        ControlAction::ToggleStatusBar => {
            if let Some(hud) = game.hud.as_mut() {
                let shown = hud.toggle_status_bar();
                crate::interface_config::remember_status_bar(shown);
                info!("Status bar {}", if shown { "shown" } else { "hidden" });
            }
        }
        ControlAction::ToggleFpsDisplay => {
            if let Some(hud) = game.hud.as_mut() {
                hud.fps.toggle();
            }
        }
        ControlAction::ToggleScores => {
            if let Some(hud) = game.hud.as_mut() {
                hud.toggle_scores();
            }
        }
        _ => return false,
    }
    true
}

pub(super) fn press_actions(game: &mut GameView, presses: Vec<(ControlAction, bool)>) {
    for (action, shift) in presses {
        {
            match action {
                ControlAction::PauseGame if game.live.as_ref().is_some_and(|l| l.game.is_net()) => {
                }
                ControlAction::PauseGame => {
                    game.paused = !game.paused;
                    info!("Game {}", if game.paused { "PAUSED" } else { "RESUMED" });
                    game.sync_replay_theater_playback();
                }
                ControlAction::OverheadMap => match game.live.as_mut() {
                    Some(live) => live.mouse.overhead_map = true,
                    None => game.film_mouse.overhead_map = true,
                },
                a if a.preset_index().is_some() => {
                    if let (Some(live), Some(sim), Some(number)) = (
                        game.live.as_mut(),
                        game.replay.as_ref().and_then(TflReplay::sim),
                        a.preset_index(),
                    ) {
                        let busy = live.mouse.left || live.mouse.right;
                        if live.selection.number_key(sim, number, shift, busy) {
                            live.local_sprites.remove_local_sprites(
                                crate::move_marker::RemoveMode::ClearUnlessTimed,
                                live.game_time,
                            );
                        }
                        println!(
                            "TFL game: {} (formation {}, mode {:?})",
                            a.config_name(),
                            live.selection.formation,
                            live.selection.mode
                        );
                    }
                }
                a => {
                    if let (Some(live), Some(sim), Some(order)) = (
                        game.live.as_mut(),
                        game.replay.as_ref().and_then(TflReplay::sim),
                        tfl_input::keys::key_order(a, shift),
                    ) {
                        println!("TFL game: {} ({order:?})", a.config_name());
                        live.selection.key(sim, order);
                        for c in std::mem::take(&mut live.selection.orders) {
                            live.game.give(c);
                        }
                        if std::mem::take(&mut live.selection.clear_markers) {
                            live.local_sprites.remove_local_sprites(
                                crate::move_marker::RemoveMode::ClearUnlessTimed,
                                live.game_time,
                            );
                        }
                    }
                }
            }
        }
    }
}

impl TflApp {
    pub(super) fn poll_volume_adjustment(&mut self) {
        let Some(game) = self.game.as_mut() else {
            return;
        };
        let now_ms = self.started.elapsed().as_millis() as u32;
        let down = self.keys.is_down(crate::audio_out::VOLUME_DOWN_KEY);
        let up = self.keys.is_down(crate::audio_out::VOLUME_UP_KEY);
        let shift = self.keys.is_down(crate::controls::MythKey::SHIFT);
        let current = self
            .audio
            .as_ref()
            .map_or(0.0, crate::audio_out::AudioLink::master_volume);
        let Some(adj) = game.volume_adjust.update(down, up, shift, current, now_ms) else {
            return;
        };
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

    pub(super) fn press(&mut self, key: crate::controls::MythKey) {
        let shift = self.keys.modifiers().shift;
        let Some(game) = self.game.as_mut() else {
            return;
        };
        game.typed.latch(key);
        if let Some(hud) = game.hud.as_mut() {
            display_chat_press(
                hud,
                &self.controls,
                &self.keys,
                key,
                self.caps_lock_key.is_down(),
            );
        }
        let actions = self.controls.actions_for_press(key, &self.keys);
        self.double_tap_event(key, &actions, false);
        let Some(game) = self.game.as_mut() else {
            return;
        };
        let mut brightness_delta = 0i16;
        for action in actions {
            match action {
                ControlAction::Quicksave => {
                    if let (Some(_), Some(menus)) = (game.live.as_ref(), self.menus.as_mut()) {
                        menus.session.act(mandrake_session::Action::Quicksave);
                    }
                }
                ControlAction::DarkenLighting => {
                    brightness_delta -= crate::lighting::NIGHT_BRIGHTNESS_STEP;
                }
                ControlAction::BrightenLighting => {
                    brightness_delta += crate::lighting::NIGHT_BRIGHTNESS_STEP;
                }
                a => {
                    if !press_now(game, a, shift) {
                        game.presses.push((a, shift));
                    }
                }
            }
        }
        if brightness_delta != 0 {
            self.adjust_night_brightness(brightness_delta);
        }
    }

    pub(super) fn adjust_night_brightness(&mut self, delta: i16) {
        let Some(game) = self.game.as_mut() else {
            return;
        };
        let current = game
            .current_night_brightness()
            .or(self.args.night_brightness)
            .unwrap_or(crate::lighting::NIGHT_BRIGHTNESS_DEFAULT);
        let next = mandrake_conf::step_night_brightness(current, delta);
        self.args.night_brightness = Some(next);
        self.dev_console.registry.sync_live(
            "display.night_brightness",
            crate::dev_console::CvarValue::Int(i32::from(next)),
        );
        let map_lit = game.apply_night_brightness(next);
        let msg = crate::lighting::night_brightness_hud_message(next, map_lit);
        info!("{msg}");
        if let Some(hud) = game.hud.as_mut() {
            hud.print_transient(crate::lighting::NIGHT_BRIGHTNESS_HUD_PREFIX, msg.as_bytes());
        }
        if let Some(path) = game.settings_path.as_deref()
            && let Err(e) = crate::settings::save_night_brightness(path, next)
        {
            tracing::warn!("night_brightness: failed saving to {}: {e}", path.display());
        }
    }

    pub(super) fn double_tap_event(
        &mut self,
        key: crate::controls::MythKey,
        actions: &[ControlAction],
        repeat: bool,
    ) {
        let Some(live) = self.game.as_mut().and_then(|g| g.live.as_mut()) else {
            return;
        };
        let mods = self.keys.modifiers();
        let held: Vec<u16> = ControlAction::ALL
            .iter()
            .filter(|&&a| self.controls.is_held(a, &self.keys))
            .filter_map(|a| a.engine_id())
            .collect();
        let words = crate::local_input::double_tap_words(
            (live.mouse.left, live.mouse.right),
            (mods.alt, mods.ctrl, mods.shift),
            repeat,
            &held,
        );
        live.selection.machine.presets.key_event(
            key,
            words,
            actions.iter().filter_map(|a| a.preset_index()),
        );
    }

    pub(super) fn wheel_notch(&mut self, up: f32) {
        use crate::controls::WheelEffect;
        if up == 0.0 {
            return;
        }
        let shift = self.keys.modifiers().shift;
        match self
            .wheel
            .notch(up > 0.0, shift, self.controls.options.mouse_wheel)
        {
            WheelEffect::ZoomPreset(zoom_in) => {
                if let Some(game) = self.game.as_mut() {
                    game.observer.cycle_zoom_preset(zoom_in);
                }
            }
            WheelEffect::CyclePresets { up } => {
                if let Some(live) = self.game.as_mut().and_then(|g| g.live.as_mut()) {
                    live.selection.machine.presets.wheel_notch(up);
                }
            }
            WheelEffect::NotImplemented(_) => {
                debug!(
                    "TFL: mouse_wheel = \"{}\" does nothing in TFL",
                    self.controls.options.mouse_wheel.as_str()
                );
            }
            WheelEffect::None | WheelEffect::Hold => {}
        }
    }

    pub(super) fn current_ui(&self) -> UiScale {
        self.ui.unwrap_or_else(|| {
            UiScale::new(
                crate::ui_scale::UiScaleMode::Native,
                self.size.0,
                self.size.1,
            )
        })
    }

    pub(super) fn bar_mouse(&mut self) -> Option<BarMouse<'_>> {
        let ui = self.current_ui();
        let (Some(game), Some((x, y))) = (self.game.as_mut(), self.mouse) else {
            return None;
        };
        if game.modal() || game.hud.is_none() {
            return None;
        }
        let (lx, ly) = ui.to_logical(x as f32, y as f32);
        let logical = (ui.logical.0 as i32, ui.logical.1 as i32);
        Some((game, logical, (lx, ly)))
    }

    pub(super) fn replay_hud_moved(&mut self) -> bool {
        let ui = self.current_ui();
        let (Some(game), Some((x, y))) = (self.game.as_mut(), self.mouse) else {
            return false;
        };
        if game.modal() || !game.replay_theater_visible() {
            return false;
        }
        let (lx, ly) = ui.to_logical(x as f32, y as f32);
        let (vw, vh) = (ui.logical.0 as i32, ui.logical.1 as i32);
        let (action, consumed) = {
            let Some(theater) = game.replay_theater.as_mut() else {
                return false;
            };
            let action = theater.state.on_pointer_move(lx as f32, ly as f32, vw, vh);
            let consumed = theater.state.dragging_scrub
                || theater.state.contains_point(lx as f32, ly as f32, vw, vh);
            (action, consumed)
        };
        if let Some(action) = action {
            game.handle_replay_hud_action(action);
        }
        consumed
    }

    pub(super) fn replay_hud_click(&mut self) -> bool {
        let ui = self.current_ui();
        let (Some(game), Some((x, y))) = (self.game.as_mut(), self.mouse) else {
            return false;
        };
        if game.modal() || !game.replay_theater_visible() {
            return false;
        }
        let (lx, ly) = ui.to_logical(x as f32, y as f32);
        let (vw, vh) = (ui.logical.0 as i32, ui.logical.1 as i32);
        let (consumed, action) = {
            let Some(theater) = game.replay_theater.as_mut() else {
                return false;
            };
            theater.state.on_pointer_down(lx as f32, ly as f32, vw, vh)
        };
        if let Some(action) = action {
            game.handle_replay_hud_action(action);
        }
        consumed
    }

    pub(super) fn replay_hud_release(&mut self) -> bool {
        let Some(game) = self.game.as_mut() else {
            return false;
        };
        if game.live.is_some() {
            return false;
        }
        game.replay_theater
            .as_mut()
            .is_some_and(|theater| theater.state.on_pointer_up())
    }

    pub(super) fn replay_hud_contains_cursor(&self) -> bool {
        let ui = self.current_ui();
        let (Some(game), Some((x, y))) = (self.game.as_ref(), self.mouse) else {
            return false;
        };
        if game.modal() || !game.replay_theater_visible() {
            return false;
        }
        let (lx, ly) = ui.to_logical(x as f32, y as f32);
        let (vw, vh) = (ui.logical.0 as i32, ui.logical.1 as i32);
        game.replay_theater
            .as_ref()
            .is_some_and(|t| t.state.contains_point(lx as f32, ly as f32, vw, vh))
    }

    pub(super) fn bar_click(&mut self) -> bool {
        let Some((game, logical, (lx, ly))) = self.bar_mouse() else {
            return false;
        };
        game.hud
            .as_mut()
            .is_some_and(|hud| hud.press(logical, lx, ly))
    }

    pub(super) fn right_click_blocked_by_ui(&mut self) -> bool {
        let Some((game, logical, (lx, ly))) = self.bar_mouse() else {
            return false;
        };
        let Some(hud) = game.hud.as_mut() else {
            return false;
        };
        hud.on_bar(logical, lx, ly) || hud.map_rect(logical).is_some_and(|r| r.contains(lx, ly))
    }

    pub(super) fn bar_moved(&mut self) {
        if let Some((game, logical, (lx, ly))) = self.bar_mouse()
            && let Some(hud) = game.hud.as_mut().filter(|h| h.tracking())
        {
            hud.moved(logical, lx, ly);
        }
    }

    pub(super) fn bar_release(&mut self) -> bool {
        let Some((game, logical, (lx, ly))) = self.bar_mouse() else {
            return false;
        };
        let Some(hud) = game.hud.as_mut().filter(|h| h.tracking()) else {
            return false;
        };
        match hud.release(logical, lx, ly) {
            Some(BarButton::Pause) => {
                game.paused = !game.paused;
                info!("Game {}", if game.paused { "PAUSED" } else { "RESUMED" });
                println!("TFL status bar: pause ({lx}, {ly})");
                game.sync_replay_theater_playback();
            }
            Some(BarButton::Sketch) => {
                let on = hud.toggle_sketch();
                println!(
                    "TFL status bar: sketch ({lx}, {ly}): {}",
                    if on { "on" } else { "off" }
                );
            }
            Some(BarButton::EraseSketch) => {
                hud.erase_sketch();
                println!("TFL status bar: the sketch erased");
            }
            Some(BarButton::OverheadMap) => {
                hud.toggle_map();
                println!(
                    "TFL status bar: overhead map ({lx}, {ly}): {}",
                    if hud.map_shown() { "shown" } else { "hidden" }
                );
            }
            None => {}
        }
        true
    }

    pub(super) fn live_key_with(
        &mut self,
        code: KeyCode,
        mapped: Option<crate::controls::MythKey>,
        event: KeyIn<'_>,
    ) -> bool {
        let is_net = self
            .game
            .as_ref()
            .and_then(|g| g.live.as_ref())
            .is_some_and(|l| l.game.is_net());
        let dir = match self.menus.as_ref() {
            Some(m) => m.session.tfl().map(|t| t.game_dir.clone()),
            None if is_net => crate::tfl_game::chosen_game(&self.args).1,
            None => None,
        };
        let loading = !matches!(self.load, LoadFlow::Idle);
        let held = self.keys.modifiers();
        let Some(game) = self.game.as_mut() else {
            return false;
        };
        if game.live.is_none() && self.menus.is_none() {
            return false;
        }
        let pressed = event.pressed;
        if game.quit.is_some() && !game.modal() {
            return code == KeyCode::Escape;
        }
        if game.quit.is_some() {
            let quicksave = pressed
                && !event.repeat
                && game.live.is_some()
                && mapped.is_some_and(|k| {
                    self.controls
                        .actions_for_press(k, &self.keys)
                        .contains(&ControlAction::Quicksave)
                });
            if quicksave && let Some(menus) = self.menus.as_mut() {
                menus.session.act(mandrake_session::Action::Quicksave);
                return true;
            }
            let (shift, alt) = game
                .live
                .as_ref()
                .map_or((held.shift, false), |l| (l.mouse.shift, l.mouse.alt));
            let mut modifiers = ModifiersState::empty();
            modifiers.set(ModifiersState::SHIFT, shift);
            modifiers.set(ModifiersState::ALT, alt);
            modifiers.set(ModifiersState::CONTROL, held.ctrl);
            crate::app::shell_menu::key_events(
                PhysicalKey::Code(code),
                pressed,
                event.repeat,
                event.text,
                modifiers,
                &mut game.quit_events,
            );
            return true;
        }
        if code == KeyCode::Escape && pressed && !event.repeat {
            if loading {
                return true;
            }
            game.quit = Self::open_quit_dialog(&mut self.quit_cache, dir);
            match (game.quit.is_some(), self.menus.as_mut()) {
                (true, Some(menus)) => {
                    menus.session.act(mandrake_session::Action::OpenPause);
                    if matches!(
                        menus.session.screen(),
                        mandrake_session::Screen::Playing {
                            overlay: Some(mandrake_session::Overlay::Paused(_))
                        }
                    ) {
                        println!(
                            "TFL game: {}the quit dialog open",
                            if is_net { "" } else { "paused, " }
                        );
                    } else {
                        tracing::warn!(
                            "TFL game: the session opened no quit dialog on {:?}",
                            menus.session.screen()
                        );
                        Self::close_quit_dialog(&mut self.quit_cache, &mut game.quit);
                    }
                }
                (true, None) if is_net => {
                    let host = game
                        .live
                        .as_ref()
                        .and_then(|l| l.game.net())
                        .is_some_and(|n| n.play.is_host());
                    game.net_pause = Some(net_quit_dialog(host));
                    println!("TFL network game: the quit dialog open");
                }
                _ => {
                    tracing::error!("TFL game: no quit dialog (bina qudi); back to the menus");
                    self.leave_game();
                }
            }
            return true;
        }
        false
    }

    pub(super) fn text_key(
        &mut self,
        key: Option<crate::controls::MythKey>,
        event: &winit::event::KeyEvent,
    ) -> bool {
        let Some(live) = self.game.as_mut().and_then(|g| g.live.as_mut()) else {
            return false;
        };
        if !live.selection.input.typing() {
            return false;
        }
        if event.state == ElementState::Released {
            if let Some(key) = key {
                self.keys.release(key);
            }
            return true;
        }
        let ch = event
            .text
            .as_deref()
            .map(str::as_bytes)
            .filter(|b| b.len() == 1 && (0x20..0x7f).contains(&b[0]))
            .map(|b| b[0]);
        if let Some(key) = key {
            live.selection.text_key(key.0, ch);
        }
        true
    }

    pub(super) fn live_mouse(&mut self, event: &WindowEvent) {
        let ui = self.current_ui();
        let right_click_through_ui = self.controls.options.right_click_through_ui;
        let Some(game) = self.game.as_mut() else {
            return;
        };
        let fit = quit_fit(game.quit.as_ref(), ui);
        let Some(live) = game.live.as_mut() else {
            if game.quit.is_some() {
                match event {
                    WindowEvent::CursorMoved { position, .. } => {
                        let (x, y) =
                            fit.to_canvas(position.x.floor() as i32, position.y.floor() as i32);
                        game.quit_events.push(UiEvent::PointerMoved { x, y });
                    }
                    WindowEvent::MouseInput { state, button, .. } => {
                        let left = match button {
                            MouseButton::Left => true,
                            MouseButton::Right => false,
                            _ => return,
                        };
                        let pressed = *state == ElementState::Pressed;
                        game.quit_events.push(UiEvent::Button { left, pressed });
                    }
                    _ => {}
                }
            } else if game.replay.is_some() {
                feed_mouse(&mut game.film_mouse, event);
            }
            return;
        };
        let modeless = game.quit.as_ref().and_then(TflQuitDialog::modeless_rect);
        let route = match modeless {
            Some(rect) => {
                let at = match event {
                    WindowEvent::CursorMoved { position, .. } => {
                        (position.x.floor() as i32, position.y.floor() as i32)
                    }
                    _ => live.mouse.cursor,
                };
                crate::app::input::modeless_route(
                    event,
                    fit.to_canvas(at.0, at.1),
                    rect,
                    &mut game.modeless_press,
                    right_click_through_ui,
                )
            }
            None if game.quit.is_some() => ModelessRoute::Dialog,
            None => {
                game.modeless_press = false;
                ModelessRoute::Game
            }
        };
        let dialog = route != ModelessRoute::Game;
        let to_game = route != ModelessRoute::Dialog;
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let p = (position.x.floor() as i32, position.y.floor() as i32);
                live.mouse.cursor = p;
                if dialog {
                    let (x, y) = fit.to_canvas(p.0, p.1);
                    game.quit_events.push(UiEvent::PointerMoved { x, y });
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let left = match button {
                    MouseButton::Left => true,
                    MouseButton::Right => false,
                    _ => return,
                };
                let pressed = *state == ElementState::Pressed;
                if dialog {
                    game.quit_events.push(UiEvent::Button { left, pressed });
                }
                if !to_game {
                    return;
                }
                if pressed {
                    live.mouse.press(left);
                } else if left {
                    live.mouse.left = false;
                } else {
                    live.mouse.right = false;
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                live.mouse.shift = m.state().shift_key();
                live.mouse.alt = m.state().alt_key();
            }
            _ => {}
        }
    }

    pub(super) fn toggle_overhead_map(
        mouse: &mut Mouse,
        hud: Option<&mut TflHud>,
        cleared: bool,
        locked: bool,
        quit_open: bool,
        label: &str,
    ) {
        if std::mem::take(&mut mouse.overhead_map)
            && !cleared
            && !locked
            && !quit_open
            && let Some(hud) = hud
        {
            hud.toggle_map();
            println!(
                "{label}: Overhead Map: {}",
                if hud.map_shown() { "shown" } else { "hidden" }
            );
        }
    }

    pub(super) fn clear_action(action: tfl_input::MouseAction) -> tfl_input::MouseAction {
        tfl_input::MouseAction {
            time: action.time,
            cursor: action.cursor,
            sniffed_away: true,
            ..Default::default()
        }
    }

    pub(super) fn pick_camera_and_fraction<'a>(
        smooth: bool,
        render_camera: &'a Camera,
        camera: &'a Camera,
        fraction: i32,
    ) -> (&'a Camera, i32) {
        if smooth {
            (render_camera, fraction)
        } else {
            (camera, FRACTION_ONE)
        }
    }

    pub(super) fn center_on_selection(
        game: &mut GameView,
        selected: &[usize],
        size: (u32, u32),
        in_view_test: bool,
    ) {
        let Some(sim) = game.replay.as_ref().and_then(TflReplay::sim) else {
            return;
        };
        let camera = if game.smooth {
            &game.render_camera
        } else {
            &game.camera
        };
        if center_selection(
            sim,
            selected,
            camera,
            size,
            &mut game.camera_control,
            &mut game.observer,
            &game.map,
            in_view_test,
        ) {
            place_camera_at(&game.map, &game.observer, &mut game.camera);
            game.camera_before = game.camera.current_state();
            game.render_camera = game.camera.clone();
        }
    }

    pub(super) fn sync_common_mouse(mouse: &mut Mouse, controls: &Controls, keys: &HeldKeys) {
        mouse.center_held = controls.is_held(ControlAction::CenterSelection, keys);
        mouse.option = keys.is_down(crate::controls::MythKey::OPTION);
        mouse.control = keys.is_down(crate::controls::MythKey::CONTROL);
    }

    pub(super) fn live_tick_with(
        game: &mut GameView,
        size: (u32, u32),
        ui: UiScale,
        cleared: bool,
        locked: bool,
        live_history: Option<&crate::world_view::tfl::ObjectHistory>,
    ) {
        let quit_open = game.modal();
        let Some(live) = game.live.as_mut() else {
            return;
        };
        live.time += 1;
        let paused = game.paused || quit_open;
        if !paused {
            live.game_time = live.game_time.wrapping_add(1);
        }
        let mut action = live.mouse.action(live.time, size);
        Self::toggle_overhead_map(
            &mut live.mouse,
            game.hud.as_mut(),
            cleared,
            locked,
            quit_open,
            "TFL game",
        );
        if cleared {
            action = Self::clear_action(action);
        }
        let (lx, ly) = ui.to_logical(action.cursor.0 as f32, action.cursor.1 as f32);
        let poll = game
            .hud
            .as_mut()
            .filter(|_| !quit_open && !locked)
            .and_then(|hud| {
                hud.map_mouse(
                    (ui.logical.0 as i32, ui.logical.1 as i32),
                    action.left_held || action.left_pressed,
                    (lx, ly),
                    live.game_time,
                )
            });
        if let Some(hud) = game.hud.as_mut() {
            for (flags, points) in hud.take_sketch_commands() {
                live.game.give(crate::tfl_live::film::command(
                    SKETCH_COMMAND,
                    &sketch_payload(flags, &points),
                ));
            }
        }
        let on_map = match poll {
            Some(crate::tfl_minimap::MapPoll::Centre(p)) => Some(p),
            _ => None,
        };
        if let Some(point) = on_map {
            let o = &game.observer;
            let before = (o.origin[1], o.base_elevation, o.zoom);
            center_observer(&mut game.observer, &game.map, point);
            if action.left_pressed {
                let o = &game.observer;
                println!(
                    "TFL overhead map: press ({lx}, {ly}) -> world {point:?}: height, pitch, \
                     zoom {before:?} -> {:?}",
                    (o.origin[1], o.base_elevation, o.zoom)
                );
            }
        }
        if poll.is_none()
            && !quit_open
            && let Some(sim) = game.replay.as_ref().and_then(TflReplay::sim)
        {
            let (camera, fraction) = Self::pick_camera_and_fraction(
                game.smooth,
                &game.render_camera,
                &game.camera,
                game.fraction,
            );
            let world = drawn_world_with_live(game.replay.as_ref(), fraction, live_history);
            let view = tfl_input::View {
                camera,
                size,
                mesh: &game.map.mesh,
                world: &world,
                models: game.scene.as_ref().map(TflScene::model_pick),
            };
            if let Some(order) = live.selection.update(sim, &view, action) {
                println!(
                    "TFL game: tick {}: move {:?} to {:?} (flags {:#x}, formation {}, facing {:#06x})",
                    live.game.tick(),
                    order.monsters,
                    order.waypoints,
                    order.flags,
                    order.formation,
                    order.facing
                );
                let payload = tfl_live::film::movement_payload(
                    order.flags,
                    order.formation,
                    order.facing,
                    &order.monsters,
                    &order.waypoints,
                );
                live.game
                    .give(tfl_live::film::movement_command(0, 0, &payload));
            }
            if std::mem::take(&mut live.selection.clear_markers) {
                live.local_sprites.remove_local_sprites(
                    crate::move_marker::RemoveMode::ClearUnlessTimed,
                    live.game_time,
                );
            }
            if let Some(point) = live.selection.attack_marker.take() {
                crate::move_marker::attack_ground_marker_of(
                    &mut live.local_sprites,
                    live.marker_collection,
                    point,
                    live.game_time,
                );
            }
            if let Some(request) = live.selection.markers.take() {
                tfl_input::ground_markers(
                    &mut live.local_sprites,
                    sim,
                    live.marker_collection,
                    &request,
                    live.game_time,
                );
            }
            for c in std::mem::take(&mut live.selection.orders) {
                println!(
                    "TFL game: tick {}: order type {} {:02x?}",
                    live.game.tick(),
                    c.command_type.to_u8(),
                    c.raw_payload
                );
                live.game.give(c);
            }
        }
        let center = live.selection.center.take();
        let popup = live.selection.preset_popup.take();
        if let Some(sim) = game.replay.as_ref().and_then(TflReplay::sim)
            && let (Some(preset), Some(hud)) = (popup, game.hud.as_mut())
        {
            hud.show_preset_popup(
                &live
                    .selection
                    .strings
                    .insp
                    .first()
                    .cloned()
                    .unwrap_or_default(),
                sim,
                &live.selection.selected,
                preset,
                live_viewer(sim),
                game.speed.polls(),
            );
        }
        let center_selected = center
            .filter(|_| !locked && !quit_open)
            .map(|in_view_test| (in_view_test, live.selection.selected.clone()));
        if let Some((in_view_test, selected)) = center_selected {
            Self::center_on_selection(game, &selected, size, in_view_test);
        }
        let Some(live) = game.live.as_mut() else {
            return;
        };
        let asked = std::mem::take(&mut live.selection.voices);
        let voices = match game.replay.as_mut() {
            Some(r) if !asked.is_empty() => r.monsters_voices(&asked),
            _ => Vec::new(),
        };
        if let (Some(hud), Some(r)) = (game.hud.as_ref(), game.replay.as_mut()) {
            r.set_overhead_map_state(hud.map_state());
        }
        let mut stepped = 0;
        let mut voices = voices;
        match &mut live.game {
            LiveGame::Solo(solo) => {
                for _ in 0..game.speed.advance(1, paused) {
                    if !steps_on(game.replay.as_ref(), None) || !solo.step(&mut game.replay) {
                        break;
                    }
                    stepped += 1;
                }
            }
            LiveGame::Net(net) => {
                let frame = net.frame(&mut game.replay, 1);
                stepped = frame.stepped;
                net_news(net, frame, game.hud.as_mut(), &mut voices);
            }
        }
        play_sounds(
            &mut live.sound,
            &game.map,
            game.scene.as_mut(),
            &mut game.replay,
            &game.observer,
            stepped,
            voices,
            game.hud.as_mut(),
        );
        if let Some(sim) = game.replay.as_ref().and_then(TflReplay::sim) {
            live.selection.forget_removed(sim);
            if let Some(hud) = game.hud.as_mut() {
                hud.update_selection(sim, &live.selection.selected, live_viewer(sim));
            }
        }
        if let Some(hud) = game.hud.as_mut() {
            hud.set_prompts(
                &live.selection.prompts,
                &live.selection.input,
                live.time as i32,
            );
            for m in std::mem::take(&mut live.selection.messages) {
                hud.print(&m);
            }
        }
    }

    pub(super) fn film_poll_with(
        game: &mut GameView,
        size: (u32, u32),
        ui: UiScale,
        rules: impl FnOnce() -> crate::selection_input::SelectionRules,
        cleared: bool,
        locked: bool,
        live_history: Option<&crate::world_view::tfl::ObjectHistory>,
    ) {
        let quit_open = game.quit.is_some();
        game.film_time += 1;
        let mut action = game.film_mouse.action(game.film_time, size);
        Self::toggle_overhead_map(
            &mut game.film_mouse,
            game.hud.as_mut(),
            cleared,
            locked,
            quit_open,
            "TFL film",
        );
        if cleared {
            action = Self::clear_action(action);
        }
        if quit_open || locked {
            return;
        }
        let (lx, ly) = ui.to_logical(action.cursor.0 as f32, action.cursor.1 as f32);
        let (centre, center) = {
            let Some(sim) = game.replay.as_ref().and_then(TflReplay::sim) else {
                return;
            };
            let (camera, fraction) = Self::pick_camera_and_fraction(
                game.smooth,
                &game.render_camera,
                &game.camera,
                game.fraction,
            );
            let world = drawn_world_with_live(game.replay.as_ref(), fraction, live_history);
            let view = tfl_input::View {
                camera,
                size,
                mesh: &game.map.mesh,
                world: &world,
                models: game.scene.as_ref().map(TflScene::model_pick),
            };
            let map = &game.map;
            let film = game.film_ui.get_or_insert_with(|| {
                tfl_input::FilmInterface::new(rules(), tfl_input::SelectionStrings::of_map(map))
            });
            let time = i32::try_from(game.film_time).unwrap_or(i32::MAX);
            let centre = film.poll(
                sim,
                &view,
                game.hud.as_mut(),
                action,
                (ui.logical.0 as i32, ui.logical.1 as i32),
                (lx, ly),
                time,
            );
            let center = film
                .selection
                .center
                .take()
                .map(|in_view_test| (in_view_test, film.selection.selected.clone()));
            (centre, center)
        };
        if let Some(point) = centre {
            center_observer(&mut game.observer, &game.map, point);
            if action.left_pressed {
                println!(
                    "TFL film: overhead map: press ({lx}, {ly}) -> world {point:?}: observer origin {:?}",
                    game.observer.origin
                );
            }
        } else if let Some((in_view_test, selected)) = center {
            Self::center_on_selection(game, &selected, size, in_view_test);
        }
        if action.left_pressed
            && let Some(film) = game.film_ui.as_ref()
            && !film.selection.selected.is_empty()
        {
            println!("TFL film: looking at {:?}", film.selection.selected);
        }
    }

    pub(super) fn menu_event(&mut self, event: &WindowEvent) {
        let ui = self.current_ui();
        let Some(menus) = self.menus.as_mut() else {
            return;
        };
        if let Some(playing) = menus.movie.as_mut() {
            if playing.movie.skippable
                && crate::app::cutscene::is_skip(event)
                && let Some(film) = playing.film.as_mut()
            {
                film.skip();
            }
            return;
        }
        let fit = if self.report_backdrop.is_some() {
            quit_dialog_fit(ui)
        } else {
            CanvasFit::new(self.size, CANVAS)
        };
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = fit.to_canvas(position.x.floor() as i32, position.y.floor() as i32);
                menus.events.push(UiEvent::PointerMoved { x, y });
            }
            WindowEvent::ModifiersChanged(m) => menus.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                let pressed = event.state == ElementState::Pressed;
                if event.physical_key == PhysicalKey::Code(KeyCode::KeyG) {
                    menus.g_held = pressed;
                }
                crate::app::shell_menu::key_events(
                    event.physical_key,
                    pressed,
                    event.repeat,
                    event.text.as_deref(),
                    menus.modifiers,
                    &mut menus.events,
                );
            }
            WindowEvent::Focused(false) => menus.clear_held_input(),
            other => menus.events.extend(crate::app::shell_menu::ui_event(other)),
        }
    }
}
