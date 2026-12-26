use crate::app::ClientApp;
use crate::app::shell::{WindowFacts, binding_modifiers};
use crate::clock::Instant;
use crate::controls::{ControlAction, MythKey, WheelEffect};
use crate::interface_setup::world_frame;
use crate::overlays::MoveGesture;
use crate::picking::{
    PickWorld, drawn_units_in_rect, hover_pick, ray_terrain_intersection, unproject_cursor,
};
use crate::region_view::{VIEW_BARS, ViewBars, view_bars};
use crate::{
    audio_out, command_bar, controls, hud, media, move_marker, selection_input, selection_rules,
    ui_scale,
};
use mandrake_view::selection;
use tracing::{debug, info};
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{Key, KeyCode, KeyLocation, ModifiersState, NamedKey, PhysicalKey};

const PIXELS_PER_WHEEL_NOTCH: f64 = 40.0;
const BACKQUOTE_KEY: MythKey = MythKey(0x10);

#[derive(Default)]
pub(crate) struct WheelNotches {
    pixels: f64,
}

impl WheelNotches {
    pub(crate) fn clear(&mut self) {
        self.pixels = 0.0;
    }

    pub(crate) fn push(&mut self, delta: MouseScrollDelta) -> i32 {
        match delta {
            MouseScrollDelta::LineDelta(_, y) => {
                self.pixels = 0.0;
                if y > 0.0 {
                    1
                } else if y < 0.0 {
                    -1
                } else {
                    0
                }
            }
            MouseScrollDelta::PixelDelta(pos) => {
                if pos.y == 0.0 {
                    return 0;
                }
                if self.pixels != 0.0 && pos.y.signum() != self.pixels.signum() {
                    self.pixels = 0.0;
                }
                self.pixels += pos.y;
                let notches = (self.pixels / PIXELS_PER_WHEEL_NOTCH).trunc() as i32;
                self.pixels -= f64::from(notches) * PIXELS_PER_WHEEL_NOTCH;
                notches
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DialogAsk {
    Pause,
    Hints,
    Quicksave,
}

pub(crate) fn right_click_mode(option: controls::RightClick) -> selection_input::RightClickMode {
    use selection_input::RightClickMode;
    match option {
        controls::RightClick::Ignored => RightClickMode::Ignored,
        controls::RightClick::GestureMove => RightClickMode::GestureMove,
        controls::RightClick::AttackGround => RightClickMode::AttackGround,
        controls::RightClick::DeselectUnits => RightClickMode::DeselectUnits,
    }
}

const UP_ARROW: MythKey = MythKey(0x48);

pub(crate) fn myth_key(code: KeyCode) -> Option<MythKey> {
    use KeyCode::*;
    let name = match code {
        Escape => "Escape",
        F1 => "F1",
        F2 => "F2",
        F3 => "F3",
        F4 => "F4",
        F5 => "F5",
        F6 => "F6",
        F7 => "F7",
        F8 => "F8",
        F9 => "F9",
        F10 => "F10",
        F11 => "F11",
        F12 => "F12",
        F13 => "F13",
        F14 => "F14",
        F15 => "F15",
        Backquote => "Backquote",
        Digit1 => "1",
        Digit2 => "2",
        Digit3 => "3",
        Digit4 => "4",
        Digit5 => "5",
        Digit6 => "6",
        Digit7 => "7",
        Digit8 => "8",
        Digit9 => "9",
        Digit0 => "0",
        Minus => "Minus",
        Equal => "Plus",
        Backspace => "Delete",
        Tab => "Tab",
        KeyQ => "Q",
        KeyW => "W",
        KeyE => "E",
        KeyR => "R",
        KeyT => "T",
        KeyY => "Y",
        KeyU => "U",
        KeyI => "I",
        KeyO => "O",
        KeyP => "P",
        BracketLeft => "Left Brace",
        BracketRight => "Right Brace",
        Backslash => "Backslash",
        CapsLock => "Caps Lock",
        KeyA => "A",
        KeyS => "S",
        KeyD => "D",
        KeyF => "F",
        KeyG => "G",
        KeyH => "H",
        KeyJ => "J",
        KeyK => "K",
        KeyL => "L",
        Semicolon => "Semicolon",
        Quote => "Quote",
        Enter => "Return",
        ShiftLeft | ShiftRight => "Shift",
        KeyZ => "Z",
        KeyX => "X",
        KeyC => "C",
        KeyV => "V",
        KeyB => "B",
        KeyN => "N",
        KeyM => "M",
        Comma => "Less Than",
        Period => "Greater Than",
        Slash => "Question Mark",
        ControlLeft | ControlRight => "Control",
        AltLeft | AltRight | SuperLeft | SuperRight => "Alt/Command",
        Space => "Space",
        ArrowUp => "Up Arrow",
        ArrowDown => "Down Arrow",
        ArrowLeft => "Left Arrow",
        ArrowRight => "Right Arrow",
        Insert | Help => "Help",
        Home => "Home",
        PageUp => "Page Up",
        Delete => "Forward Delete",
        End => "End",
        PageDown => "Page Down",
        NumLock => "Keypad Clear",
        NumpadEqual => "Keypad Equal",
        NumpadDivide => "Keypad Slash",
        NumpadMultiply => "Keypad Asterisk",
        Numpad0 => "Keypad 0",
        Numpad1 => "Keypad 1",
        Numpad2 => "Keypad 2",
        Numpad3 => "Keypad 3",
        Numpad4 => "Keypad 4",
        Numpad5 => "Keypad 5",
        Numpad6 => "Keypad 6",
        Numpad7 => "Keypad 7",
        Numpad8 => "Keypad 8",
        Numpad9 => "Keypad 9",
        NumpadSubtract => "Keypad Minus",
        NumpadAdd => "Keypad Plus",
        NumpadEnter => "Keypad Enter",
        NumpadDecimal => "Keypad Period",
        _ => return None,
    };
    MythKey::from_name(name)
}

fn named_myth_key(named: NamedKey) -> Option<MythKey> {
    let name = match named {
        NamedKey::Escape => "Escape",
        NamedKey::F1 => "F1",
        NamedKey::F2 => "F2",
        NamedKey::F3 => "F3",
        NamedKey::F4 => "F4",
        NamedKey::F5 => "F5",
        NamedKey::F6 => "F6",
        NamedKey::F7 => "F7",
        NamedKey::F8 => "F8",
        NamedKey::F9 => "F9",
        NamedKey::F10 => "F10",
        NamedKey::F11 => "F11",
        NamedKey::F12 => "F12",
        NamedKey::F13 => "F13",
        NamedKey::F14 => "F14",
        NamedKey::F15 => "F15",
        NamedKey::Backspace => "Delete",
        NamedKey::Tab => "Tab",
        NamedKey::CapsLock => "Caps Lock",
        NamedKey::Enter => "Return",
        NamedKey::Shift => "Shift",
        NamedKey::Control => "Control",
        NamedKey::Alt | NamedKey::Super | NamedKey::Meta => "Alt/Command",
        NamedKey::Space => "Space",
        NamedKey::ArrowUp => "Up Arrow",
        NamedKey::ArrowDown => "Down Arrow",
        NamedKey::ArrowLeft => "Left Arrow",
        NamedKey::ArrowRight => "Right Arrow",
        NamedKey::Insert | NamedKey::Help => "Help",
        NamedKey::Home => "Home",
        NamedKey::PageUp => "Page Up",
        NamedKey::Delete => "Forward Delete",
        NamedKey::End => "End",
        NamedKey::PageDown => "Page Down",
        NamedKey::NumLock => "Keypad Clear",
        _ => return None,
    };
    MythKey::from_name(name)
}

fn char_myth_key(s: &str) -> Option<MythKey> {
    let mut chars = s.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    if ch.is_ascii_alphabetic() {
        let upper = [ch.to_ascii_uppercase() as u8];
        return std::str::from_utf8(&upper)
            .ok()
            .and_then(MythKey::from_name);
    }
    let name = match ch {
        '`' | '~' => "Backquote",
        '1' => "1",
        '2' => "2",
        '3' => "3",
        '4' => "4",
        '5' => "5",
        '6' => "6",
        '7' => "7",
        '8' => "8",
        '9' => "9",
        '0' => "0",
        '-' | '_' => "Minus",
        '=' | '+' => "Plus",
        '[' | '{' => "Left Brace",
        ']' | '}' => "Right Brace",
        '\\' | '|' => "Backslash",
        ';' | ':' => "Semicolon",
        '\'' | '"' => "Quote",
        ',' | '<' => "Less Than",
        '.' | '>' => "Greater Than",
        '/' | '?' => "Question Mark",
        ' ' => "Space",
        _ => return None,
    };
    MythKey::from_name(name)
}

fn logical_numpad_key(logical: &Key) -> Option<MythKey> {
    let name = match logical {
        Key::Character(s) => match s.as_str() {
            "0" => "Keypad 0",
            "1" => "Keypad 1",
            "2" => "Keypad 2",
            "3" => "Keypad 3",
            "4" => "Keypad 4",
            "5" => "Keypad 5",
            "6" => "Keypad 6",
            "7" => "Keypad 7",
            "8" => "Keypad 8",
            "9" => "Keypad 9",
            "-" => "Keypad Minus",
            "+" => "Keypad Plus",
            "*" => "Keypad Asterisk",
            "/" => "Keypad Slash",
            "." => "Keypad Period",
            "=" => "Keypad Equal",
            _ => return None,
        },
        Key::Named(NamedKey::Enter) => "Keypad Enter",
        Key::Named(NamedKey::NumLock | NamedKey::Clear) => "Keypad Clear",
        _ => return None,
    };
    MythKey::from_name(name)
}

pub(crate) fn myth_key_with_layout(
    logical: &Key,
    location: KeyLocation,
    physical: Option<KeyCode>,
    system_keyboard_layout: bool,
) -> Option<MythKey> {
    if !system_keyboard_layout {
        return physical.and_then(myth_key);
    }
    if location == KeyLocation::Numpad {
        return physical
            .and_then(myth_key)
            .or_else(|| logical_numpad_key(logical));
    }
    match logical {
        Key::Named(named) => named_myth_key(*named).or_else(|| physical.and_then(myth_key)),
        Key::Character(s) => number_row_key(s.as_str(), physical)
            .or_else(|| char_myth_key(s.as_str()))
            .or_else(|| physical.and_then(myth_key)),
        _ => physical.and_then(myth_key),
    }
}

/// The number row stays the number row: on layouts such as AZERTY its keys type symbols
/// (`&é"'(-è_çà`) unless shifted, and `"`, `'`, `-` and `_` would otherwise read as Quote or Minus,
/// taking keys 3, 4, 6 and 8 away from the preset groups.
fn number_row_key(s: &str, physical: Option<KeyCode>) -> Option<MythKey> {
    let digit = match physical? {
        KeyCode::Digit1 => "1",
        KeyCode::Digit2 => "2",
        KeyCode::Digit3 => "3",
        KeyCode::Digit4 => "4",
        KeyCode::Digit5 => "5",
        KeyCode::Digit6 => "6",
        KeyCode::Digit7 => "7",
        KeyCode::Digit8 => "8",
        KeyCode::Digit9 => "9",
        KeyCode::Digit0 => "0",
        _ => return None,
    };
    if s.chars().any(|c| c.is_alphabetic()) {
        return None;
    }
    MythKey::from_name(digit)
}

/// Where to put a cursor that left the window: its last position, moved onto the nearest edge
/// (`[controls.options] confine_cursor`).
pub(crate) fn confined_cursor_target(pos: (f32, f32), size: (u32, u32)) -> Option<(f64, f64)> {
    let (w, h) = (size.0 as f32, size.1 as f32);
    if w < 1.0 || h < 1.0 {
        return None;
    }
    let (x, y) = (pos.0.clamp(0.0, w - 1.0), pos.1.clamp(0.0, h - 1.0));
    let edges = [x, w - 1.0 - x, y, h - 1.0 - y];
    let nearest = (0..4).min_by(|&a, &b| edges[a].total_cmp(&edges[b]))?;
    let (x, y) = match nearest {
        0 => (0.0, y),
        1 => (w - 1.0, y),
        2 => (x, 0.0),
        _ => (x, h - 1.0),
    };
    Some((f64::from(x), f64::from(y)))
}

pub(crate) fn myth_key_for_event(
    event: &KeyEvent,
    system_keyboard_layout: bool,
) -> Option<MythKey> {
    let physical = match event.physical_key {
        PhysicalKey::Code(code) => Some(code),
        PhysicalKey::Unidentified(_) => None,
    };
    if !system_keyboard_layout {
        return physical.and_then(myth_key);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let logical = {
        use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
        event.key_without_modifiers()
    };
    #[cfg(target_arch = "wasm32")]
    let logical = event.logical_key.clone();
    myth_key_with_layout(&logical, event.location, physical, true)
}

impl ClientApp {
    /// In fullscreen, put a cursor that left the window back on the edge it crossed, so a
    /// neighbouring monitor doesn't take it and the edge keeps scrolling.
    fn keep_cursor_in_window(&mut self) -> bool {
        if !self.controls.options.confine_cursor
            || !self.focused
            || self.freecam_mouse_captured()
            || self.dev_console.is_open()
        {
            return false;
        }
        let Some(window) = self.window.clone() else {
            return false;
        };
        if !crate::app::shell::is_window_fullscreen(&window) {
            return false;
        }
        let Some((x, y)) =
            confined_cursor_target(self.current_cursor_pos, (self.width, self.height))
        else {
            return false;
        };
        if window
            .set_cursor_position(winit::dpi::PhysicalPosition::new(x, y))
            .is_err()
        {
            return false;
        }
        self.current_cursor_pos = (x as f32, y as f32);
        self.cursor_in_window = true;
        true
    }

    pub(crate) fn cursor_ground_point(&self) -> Option<[f32; 3]> {
        let (cx, cy) = self.current_cursor_pos;
        let media = self
            .gpu_state
            .as_ref()
            .and_then(|gpu| gpu.rig.sprite_mgr.scenery_objects.media.as_deref());
        if media.is_some() {
            use selection_input::SelectionWorld;
            let (x, y) = PickWorld::myth2(
                &self.sim,
                &self.mesh_tag,
                &self.render_camera,
                (self.width, self.height),
                None,
                Vec::new(),
                media,
                (
                    view_bars(&self.ui),
                    media::local_time(self.sim.current_tick),
                ),
            )
            .gesture_point((cx as i16, cy as i16))?;
            let p = self.sim.command_point_to_world(x, y);
            let z = self
                .mesh_tag
                .elevation_at((x >> 9).max(0) as usize, (y >> 9).max(0) as usize)
                .unwrap_or(0);
            return Some([p.x.to_f32(), f32::from(z) / 512.0, p.z.to_f32()]);
        }
        let (ray_orig, ray_dir) =
            unproject_cursor(cx, cy, self.width, self.height, &self.render_camera);
        ray_terrain_intersection(ray_orig, ray_dir, &self.mesh_tag)
    }

    pub(crate) fn poll_action(&mut self) -> selection_input::InputAction {
        let (left, right) = std::mem::take(&mut self.pressed_since_poll);
        let clamp = |v: f32, size: u32| v.clamp(0.0, size.saturating_sub(1) as f32) as i16;
        let keys = &self.held_keys;
        let suppress_clear = self.selection_mode() == command_bar::SELECTION_MODE_INVENTORY
            && !self.controls.options.tilde_ignores_inventory
            && keys.is_down(BACKQUOTE_KEY);
        let console_open = self.dev_console.is_open();
        let poll = selection_input::PollState {
            cursor: (
                clamp(self.current_cursor_pos.0, self.width),
                clamp(self.current_cursor_pos.1, self.height),
            ),
            left: !console_open && (self.mouse_left_down || left),
            right: !console_open && (self.mouse_right_down || right),
            alt: !console_open && keys.is_down(MythKey::ALT_COMMAND),
            option: !console_open && keys.is_down(MythKey::OPTION),
            control: !console_open && keys.is_down(MythKey::CONTROL),
            shift: !console_open && keys.is_down(MythKey::SHIFT),
            clear_selection: !console_open
                && !suppress_clear
                && self.controls.is_held(ControlAction::ClearSelection, keys),
            attack_ground: !console_open
                && self.controls.is_held(ControlAction::AttackGround, keys),
        };
        self.selection_actions.poll(poll)
    }

    pub(crate) fn step_selection(&mut self, action: selection_input::InputAction) {
        let now_ms = self.machine_clock.elapsed().as_millis() as u32;
        let pointer_active = self.cursor_in_window
            && self.focused
            && !self.freecam_mouse_captured()
            && !self.dev_console.is_open();
        let sprites = self
            .gpu_state
            .as_ref()
            .map(|gpu| (&*gpu.rig.sprite_mgr, &self.unit_animator));
        let (sim, camera, viewport) = (&self.sim, &self.render_camera, (self.width, self.height));
        let cursor = self.current_cursor_pos;
        self.hover.update(now_ms, pointer_active, || {
            hover_pick(sim, camera, viewport, cursor, sprites)
        });
        self.interface.targets.update(action.elapsed);
        self.interface.order_hide.update(action.elapsed);
        let replay = self.sim.engine.mode == 0;
        self.selection_machine.modern_mouse_controls = self.controls.options.modern_mouse_controls;
        let step = self.selection_machine.attack_ground_right_press(
            &action,
            &self.selected_unit_ids,
            replay,
        );
        self.attack_ground_step(step);
        let mut selection = self.selected_unit_ids.clone();
        let overhead_map_click = self.minimap_click_location.take();
        let mut world = PickWorld::myth2(
            &self.sim,
            &self.mesh_tag,
            &self.render_camera,
            (self.width, self.height),
            self.gpu_state
                .as_ref()
                .map(|gpu| (&*gpu.rig.sprite_mgr, &self.unit_animator)),
            selection.clone(),
            self.gpu_state
                .as_ref()
                .and_then(|gpu| gpu.rig.sprite_mgr.scenery_objects.media.as_deref()),
            (
                view_bars(&self.ui),
                media::local_time(self.sim.current_tick),
            ),
        )
        .with_overhead_map_click(overhead_map_click);
        let selection_mode = self.selection_mode();
        let machine = &mut self.selection_machine;
        machine.left_drag_bands = self.controls.options.left_click_doesnt_gesture;
        machine.alternate_unit_selection = self.controls.options.alternate_unit_selection;
        machine.context = selection_input::PressContext {
            game_type: (self.sim.engine.game_type),
            game_options_high: self.sim.game_options_high,
            selection_mode,
        };
        let before = machine.state();
        let (left, right) = if before == selection_input::State::Idle {
            (
                selection_input::LEFT_PRESSED,
                selection_input::RIGHT_PRESSED,
            )
        } else {
            (selection_input::LEFT_HELD, selection_input::RIGHT_HELD)
        };
        let menu_exit = matches!(
            machine.context.selection_mode,
            super::detach::SELECTION_MODE_DETACH | command_bar::SELECTION_MODE_ALLY
        ) && (action.flags.test(left) || action.flags.test(right));
        let outcome = if menu_exit {
            selection_input::Outcome::None
        } else {
            machine.update(&action, &mut world, &mut selection)
        };
        let after = machine.state();
        let f = action.flags;
        let mouse_busy = if before == selection_input::State::Idle {
            f.test(selection_input::LEFT_PRESSED) || f.test(selection_input::RIGHT_PRESSED)
        } else {
            f.test(selection_input::LEFT_HELD) || f.test(selection_input::RIGHT_HELD)
        };
        let replaced =
            machine.looking() || matches!(outcome, selection_input::Outcome::SelectOnly(_));
        if replaced && let Some(h) = self.hud.as_mut() {
            h.console.clear();
        }
        if menu_exit {
            self.detach_mouse_exit();
        }
        if after != before {
            debug!(
                "selection state {before:?} -> {after:?} at t {} cursor {:?} band {:?}",
                action.time,
                action.cursor,
                self.selection_machine.band_bounds()
            );
        }
        if selection != self.selected_unit_ids {
            self.set_selection(selection);
        }
        self.selection_outcome(outcome, &action);
        let keys_run = !mouse_busy && !f.test(selection_input::CLEAR_SELECTION);
        if keys_run && self.selection_mode() == command_bar::SELECTION_MODE_ATTACK_GROUND {
            let step = self.selection_machine.attack_ground_countdown(&action);
            self.attack_ground_step(step);
        }
        let poll = crate::local_input::PresetPoll {
            mouse_busy,
            ..self.preset_poll(i32::from(action.elapsed))
        };
        let effects = self.selection_machine.presets.poll(poll);
        self.preset_effects(effects);
        let polled = keys_run && action != selection_input::InputAction::default();
        self.wheel_poll(polled);
        if polled
            && !self.preset_mode_skips_keys()
            && self
                .controls
                .is_held(ControlAction::CenterSelection, &self.held_keys)
        {
            self.center_selection(false);
        }
        if keys_run {
            let step =
                self.selection_machine
                    .attack_ground_key(&action, &self.selected_unit_ids, replay);
            self.attack_ground_step(step);
        }
        if after != selection_input::State::Gesture {
            self.move_gesture = None;
        } else {
            if self.move_gesture.is_none() {
                self.move_gesture = self.gesture_visual();
            }
            let ground = self.cursor_ground_point();
            if let (Some(g), Some(ground)) = (self.move_gesture.as_mut(), ground) {
                g.drag_to(ground);
            }
        }
    }

    pub(super) fn clear_local_order_marks(&mut self, clear_prompts: bool) {
        let now = media::local_time(self.sim.current_tick);
        self.local_sprites
            .remove_local_sprites(move_marker::RemoveMode::ClearUnlessTimed, now);
        self.sim.local_waypoints.clear();
        if clear_prompts && let Some(h) = self.hud.as_mut() {
            h.console.clear();
        }
    }

    fn attack_ground_step(&mut self, step: selection_input::AttackGroundStep) {
        use selection_input::AttackGroundStep as S;
        if step == S::None {
            return;
        }
        self.clear_local_order_marks(false);
        if let Some(h) = self.hud.as_mut() {
            match step {
                S::Enter => h.attack_ground_mode(),
                S::Exit => h.console.clear(),
                S::None | S::Refused => {}
            }
        }
    }

    fn selection_outcome(
        &mut self,
        outcome: selection_input::Outcome,
        action: &selection_input::InputAction,
    ) {
        use selection_input::Outcome;
        match outcome {
            Outcome::SelectOnly(id) | Outcome::Added(id) => {
                if let Some(u) = self.sim.units.get(&id) {
                    info!(
                        "Selected unit #{} ({}, team {}) at ({:.1}, {:.1})",
                        id,
                        u.archetype,
                        u.team,
                        u.position.x.to_f32(),
                        u.position.z.to_f32(),
                    );
                }
                self.play_unit_voices(&[id], mandrake_tag::MonsterSoundType::SELECTION);
            }
            Outcome::Attack { target } => self.order_attack_on(target, action.flags),
            Outcome::AttackGround { point, special } => self.order_attack_point(point, special),
            Outcome::AttackModel { point, special } => self.order_attack_model(point, special),
            Outcome::AttackAgain {
                attackers,
                target,
                shift,
            } => self.order_attack_again(&attackers, target, shift),
            Outcome::Move {
                point,
                facing,
                add_waypoint,
            } => self.order_ground_move(point, facing, add_waypoint),
            Outcome::UnitOrder { facing } => self.order_unit_click(facing),
            Outcome::PickUp {
                index,
                identifier,
                units,
            } => self.order_pick_up(index, identifier, &units),
            Outcome::Ignored | Outcome::None | Outcome::Released(_) => {}
        }
    }

    fn gesture_visual(&self) -> Option<MoveGesture> {
        let origin = match self.selection_machine.press_pick() {
            selection_input::PressPick::Ground((x, y)) => {
                let p = self.sim.command_point_to_world(x, y);
                let h = self
                    .mesh_tag
                    .terrain_height_at(x as f32 / 512.0, y as f32 / 512.0);
                return Some(MoveGesture {
                    origin: [p.x.to_f32(), h, p.z.to_f32()],
                    on_selection: false,
                    facing: None,
                });
            }
            selection_input::PressPick::Unit(id) => self.sim.units.get(&id)?.position,
            selection_input::PressPick::Other => return None,
        };
        Some(MoveGesture {
            origin: [origin.x.to_f32(), origin.y.to_f32(), origin.z.to_f32()],
            on_selection: true,
            facing: None,
        })
    }

    pub(super) fn press_key(&mut self, key: MythKey) {
        if key == BACKQUOTE_KEY
            && self.selection_mode() == command_bar::SELECTION_MODE_INVENTORY
            && !self.controls.options.tilde_ignores_inventory
        {
            self.inventory_select_slot(command_bar::INVENTORY_SLOT_NONE, false, true);
            return;
        }
        let shift = self.held_keys.modifiers().shift;
        let actions = self.controls.actions_for_press(key, &self.held_keys);
        self.number_key_event(key, &actions, false);
        for action in actions {
            if action.engine_id().is_some() {
                self.pending_presses.push((action, shift));
            } else if action == ControlAction::Quit {
                self.quit();
            } else {
                self.dispatch_press(action, shift);
            }
        }
    }

    fn repeat_key(&mut self, key: MythKey) {
        let shift = self.held_keys.modifiers().shift;
        let actions = self.controls.actions_for_press(key, &self.held_keys);
        self.number_key_event(key, &actions, true);
        for action in actions {
            if matches!(
                action,
                ControlAction::GameSpeedDown
                    | ControlAction::GameSpeedUp
                    | ControlAction::DarkenLighting
                    | ControlAction::BrightenLighting
            ) {
                self.dispatch_press(action, shift);
            }
        }
    }

    fn number_key_event(&mut self, key: MythKey, actions: &[ControlAction], repeat: bool) {
        use selection_input as si;
        let mut flags = si::ActionFlags::default();
        let mods = self.held_keys.modifiers();
        for (held, flag) in [
            (self.mouse_left_down, si::LEFT_HELD),
            (self.mouse_right_down, si::RIGHT_HELD),
            (mods.alt, si::ALT),
            (mods.ctrl, si::CONTROL),
            (mods.shift, si::SHIFT),
            (repeat, 0x2f),
        ] {
            if held {
                flags.set(flag);
            }
        }
        let mut held = [0u16; 64];
        let mut held_len = 0;
        for id in ControlAction::ALL
            .iter()
            .filter(|&&a| self.controls.is_held(a, &self.held_keys))
            .filter_map(|a| a.engine_id())
        {
            if held_len < held.len() {
                held[held_len] = id;
                held_len += 1;
            }
        }
        let record = crate::local_input::engine_action(flags, &held[..held_len]);
        self.selection_machine.presets.key_event(
            key,
            [record.flags[0], record.flags[1]],
            actions.iter().filter_map(|a| a.preset_index()),
        );
    }

    fn toggle_status_bar(&mut self) {
        let Some(shown) = self
            .hud
            .as_mut()
            .map(|hud| toggle_status_bar(hud, &VIEW_BARS))
        else {
            return;
        };
        crate::interface_config::remember_status_bar(shown);
        info!("Status bar {}", if shown { "shown" } else { "hidden" });
    }

    fn toggle_control_bar(&mut self) {
        let Some(shown) = self
            .hud
            .as_mut()
            .and_then(|hud| toggle_control_bar(hud, &VIEW_BARS))
        else {
            return;
        };
        crate::interface_config::remember_control_bar(shown);
        info!("Control bar {}", if shown { "shown" } else { "hidden" });
    }

    pub(super) fn net_coop_host(&self) -> bool {
        let (Some(net), w) = (self.net.as_ref(), &self.sim.engine) else {
            return false;
        };
        crate::game_speed::coop_host_may_send(
            net.is_host(),
            self.sim.game_option_flags(),
            w.formation_globals.gameplay_version,
            w.local_team(),
        )
    }

    pub(super) fn queue_system_command(&mut self, kind: u8, word: i16) {
        let [hi, lo] = word.to_be_bytes();
        let packet = mandrake_rec::CommandPacket::parse(0, 0xff, kind, &[hi, lo, 0, 0]);
        info!(
            "net: the coop host's {} {word} at tick {}",
            if kind == mandrake_sim::net_game::PAUSE {
                "pause"
            } else {
                "game speed"
            },
            self.sim.current_tick
        );
        self.sim
            .local_commands
            .push(mandrake_sim::QueuedCommand::Packet(packet));
    }

    fn adjust_game_speed(&mut self, faster: bool, shift: bool) {
        if self.net.is_some() {
            if !self.net_coop_host() {
                return;
            }
            let Some(index) = self.game_speed.adjust_as_coop_host(faster, shift) else {
                return;
            };
            info!("Game speed: index {index} requested");
            let polls = self.game_speed.polls();
            if let Some(hud) = self.hud.as_mut() {
                hud.show_speed_popup(index, polls);
            }
            self.queue_system_command(mandrake_sim::net_game::GAME_SPEED, index);
            return;
        }
        let speed = &mut self.game_speed;
        let Some(index) = speed.adjust(faster, shift) else {
            return;
        };
        let (value, polls) = (speed.speed(), speed.polls());
        info!("Game speed: {value}/256 (index {index})");
        crate::crash_report::set_pause_and_speed(self.sim_paused, Some(f32::from(value) / 256.0));
        if let Some(hud) = self.hud.as_mut() {
            hud.show_speed_popup(index, polls);
        }
    }

    fn adjust_night_brightness(&mut self, delta: i16) {
        let next = self.lighting.step_night_brightness(delta);
        self.night_brightness_override = Some(next);
        self.dev_console.registry.sync_live(
            "display.night_brightness",
            crate::dev_console::CvarValue::Int(i32::from(next)),
        );
        let msg = crate::lighting::night_brightness_hud_message(next, self.lighting.enabled);
        info!("{msg}");
        if let Some(hud) = self.hud.as_mut() {
            let now = media::local_time(self.sim.current_tick);
            hud.console_lines.cputs_transient(
                crate::lighting::NIGHT_BRIGHTNESS_HUD_PREFIX,
                msg.as_bytes(),
                now,
            );
        }
        if let Some(path) = self.settings_path.as_deref()
            && let Err(e) = crate::settings::save_night_brightness(path, next)
        {
            tracing::warn!("night_brightness: failed saving to {}: {e}", path.display());
        }
    }

    pub(crate) fn dispatch_press(&mut self, action: ControlAction, shift: bool) {
        if self.preset_mode_skips_keys()
            && matches!(
                action,
                ControlAction::RotatePreset
                    | ControlAction::ClearPreset
                    | ControlAction::SelectAll
                    | ControlAction::CenterSelection
                    | ControlAction::StopUnits
                    | ControlAction::ScatterUnits
                    | ControlAction::RetreatUnits
                    | ControlAction::SpecialAbility
                    | ControlAction::Taunt
                    | ControlAction::ChatMessage
                    | ControlAction::DetachUnits
                    | ControlAction::FormBreakAlliance
                    | ControlAction::Inventory
            )
        {
            return;
        }
        match action {
            ControlAction::ZoomIn | ControlAction::ZoomOut
                if shift && !self.freecam.active && !self.camera_control.user_camera_locked() =>
            {
                self.observer
                    .cycle_zoom_preset(action == ControlAction::ZoomIn);
            }
            ControlAction::ZoomIn | ControlAction::ZoomOut => {}
            _ if action.is_held_only() => {}
            ControlAction::Quit | ControlAction::ToggleFullscreen => {}
            ControlAction::Screenshot => self.screenshot_requested = true,
            ControlAction::ToggleFpsDisplay => {
                if let Some(hud) = self.hud.as_mut() {
                    hud.fps.toggle();
                }
            }
            ControlAction::Quicksave if self.session_map => {
                let held = self.held_keys.modifiers();
                if !shift && !held.shift && !held.ctrl {
                    self.dialog_ask = Some(DialogAsk::Quicksave);
                }
            }
            ControlAction::Quicksave => {}
            ControlAction::ToggleStatusBar => self.toggle_status_bar(),
            ControlAction::ToggleControlBar => self.toggle_control_bar(),
            ControlAction::ToggleScores => self.scores.toggle(),
            ControlAction::ToggleReplayHud => self.toggle_replay_hud(),
            ControlAction::DarkenLighting => {
                self.adjust_night_brightness(-crate::lighting::NIGHT_BRIGHTNESS_STEP);
            }
            ControlAction::BrightenLighting => {
                self.adjust_night_brightness(crate::lighting::NIGHT_BRIGHTNESS_STEP);
            }
            ControlAction::GameSpeedDown => self.adjust_game_speed(false, shift),
            ControlAction::GameSpeedUp => self.adjust_game_speed(true, shift),
            ControlAction::PauseGame if self.session_map => {
                self.dialog_ask = Some(DialogAsk::Pause);
            }
            ControlAction::PauseGame if self.own_pause.is_some() => self.open_own_pause(),
            ControlAction::PauseGame => {
                self.sim_paused = !self.sim_paused;
                self.sync_freecam_cursor();
                crate::crash_report::set_pause_and_speed(
                    self.sim_paused,
                    Some(f32::from(self.game_speed.speed()) / 256.0),
                );
                info!(
                    "Game {}",
                    if self.sim_paused { "PAUSED" } else { "RESUMED" }
                );
            }
            ControlAction::OverheadMap => {
                match self.hud.as_mut().and_then(|h| {
                    h.push(
                        hud::BarId::Status,
                        mandrake_tag::hud::status_item::OVERHEAD_MAP,
                    )
                }) {
                    Some(event) => self.hud_event(event),
                    None => {
                        self.not_implemented.report("action overhead_map");
                    }
                }
            }
            ControlAction::ClearSelection => self.set_selection(Vec::new()),
            ControlAction::SelectAll => self.select_all(),
            ControlAction::CenterSelection => {
                if !self
                    .controls
                    .is_held(ControlAction::CenterSelection, &self.held_keys)
                {
                    self.center_selection(false);
                }
            }
            ControlAction::RotatePreset => {
                let selection = self.selected_unit_ids.clone();
                let p = self.preset_poll(0);
                let effects = self.selection_machine.presets.rotate_press(
                    &self.sim.engine,
                    shift,
                    &selection,
                    p,
                );
                self.preset_effects(effects);
            }
            ControlAction::ClearPreset => {
                let look = self.selection_machine.looking();
                let selection = self.selected_unit_ids.clone();
                let effects =
                    self.selection_machine
                        .presets
                        .clear_press(&self.sim.engine, &selection, look);
                self.preset_effects(effects);
            }
            ControlAction::StopUnits => self.bar_action(
                command_bar::BarAction::General(command_bar::GENERAL_STOP),
                shift,
            ),
            ControlAction::ScatterUnits | ControlAction::RetreatUnits => self.bar_action(
                command_bar::BarAction::General(command_bar::GENERAL_SCATTER),
                shift,
            ),
            ControlAction::SpecialAbility => {
                self.bar_action(command_bar::BarAction::Special, shift)
            }
            ControlAction::Taunt => self.bar_action(
                command_bar::BarAction::General(command_bar::GENERAL_TAUNT),
                shift,
            ),
            ControlAction::ChatMessage => {
                let shift = shift || self.held_keys.modifiers().shift;
                self.bar_action(command_bar::BarAction::Whisper, shift);
            }
            ControlAction::DisplayChat => {}
            ControlAction::DetachUnits => self.detach_press(),
            ControlAction::FormBreakAlliance => {
                self.bar_action(command_bar::BarAction::Ally, shift)
            }
            ControlAction::Inventory => self.inventory_press(),
            other => {
                if let Some(number) = other.preset_index() {
                    self.number_press(number, shift);
                } else {
                    self.not_implemented
                        .report(&format!("action {}", other.config_name()));
                }
            }
        }
    }

    fn preset_mode_skips_keys(&self) -> bool {
        self.selection_mode() == command_bar::SELECTION_MODE_PRESET
            && !self.controls.options.alternate_preset_recall
    }

    pub(super) fn selection_mode(&self) -> i16 {
        self.hud
            .as_ref()
            .map_or(command_bar::SELECTION_MODE_NORMAL, |h| {
                h.console.selection_mode
            })
    }

    fn preset_poll(&self, elapsed: i32) -> crate::local_input::PresetPoll {
        crate::local_input::PresetPoll {
            elapsed,
            recall_held: self
                .controls
                .is_held(ControlAction::RecallSetPreset, &self.held_keys),
            number: ControlAction::PRESET_SELECTIONS
                .iter()
                .position(|&a| self.controls.is_held(a, &self.held_keys)),
            mode: self.selection_mode(),
            alternate: self.controls.options.alternate_preset_recall,
            mouse_busy: false,
            selection_empty: self.selected_unit_ids.is_empty(),
            look: self.selection_machine.looking(),
            replay: (self.sim.engine.mode == 0),
        }
    }

    fn wheel_poll(&mut self, reached: bool) {
        let skipped = self.preset_mode_skips_keys();
        let look = self.selection_machine.looking();
        let effects = if reached && !skipped {
            self.selection_machine.presets.wheel_poll(
                &self.sim.engine,
                &self.selected_unit_ids,
                look,
            )
        } else {
            self.selection_machine.presets.drop_wheel();
            Vec::new()
        };
        if !effects.is_empty() {
            self.preset_effects(effects);
        }
    }

    fn number_press(&mut self, number: usize, shift: bool) {
        if self.selection_machine.state() != selection_input::State::Idle
            && (self.mouse_left_down || self.mouse_right_down)
        {
            return;
        }
        if self.detach_number(number, shift) {
            return;
        }
        if self.inventory_number(number, shift) {
            return;
        }
        let p = self.preset_poll(0);
        let effects = self
            .selection_machine
            .presets
            .number_press(number, shift, p);
        self.preset_effects(effects);
    }

    fn preset_effects(&mut self, effects: Vec<crate::local_input::PresetEffect>) {
        use crate::local_input::PresetEffect as E;
        for effect in effects {
            info!("Number keys: {effect:?}");
            match effect {
                E::Formation {
                    formation,
                    in_place,
                } => self.bar_action(command_bar::BarAction::Formation(formation), in_place),
                E::Recall { preset, toggle } => {
                    let mut selection = self.selected_unit_ids.clone();
                    {
                        let w = &self.sim.engine;
                        self.selection_machine
                            .presets
                            .recall(w, preset, toggle, &mut selection);
                    }
                    if !toggle {
                        self.selection_machine.stop_looking();
                        if let Some(h) = self.hud.as_mut() {
                            h.console.clear();
                        }
                    }
                    if !toggle || selection != self.selected_unit_ids {
                        self.clear_local_order_marks(false);
                    }
                    self.set_selection(selection);
                }
                E::Create { preset } => {
                    let polls = self.game_speed.polls();
                    if let (Some(h), w) = (self.hud.as_mut(), &self.sim.engine) {
                        h.show_preset_popup(w, &self.selected_unit_ids, preset, polls);
                    }
                    let c = self
                        .selection_machine
                        .presets
                        .create(preset, &self.selected_unit_ids);
                    info!("Preset selection command: {c:?}");
                }
                E::SelectNothing => {
                    self.selection_machine.stop_looking();
                    self.clear_local_order_marks(true);
                    self.set_selection(Vec::new());
                }
                E::Center { in_view_test } => self.center_selection(in_view_test),
                E::ClearSprites => self.clear_local_order_marks(false),
                E::EnterMode(mode) => {
                    let alternate = self.controls.options.alternate_preset_recall;
                    if let Some(h) = self.hud.as_mut() {
                        let (left, right) = h
                            .prompt_tags()
                            .map(|t| t.preset_mode_prompts(mode, alternate))
                            .unwrap_or_default();
                        h.console.set(&left, &right, mode);
                    }
                }
                E::ExitMode => {
                    if let Some(h) = self.hud.as_mut() {
                        h.console.clear();
                    }
                }
                E::AllyPick { number, shift } => {
                    let team =
                        command_bar::ally_pick(&mut self.sim, self.hud.as_mut(), number, shift);
                    if team.is_some() {
                        self.ally_menu_close();
                    }
                    info!("Ally: number {number} picks team {team:?}");
                }
            }
        }
    }

    fn minimap_contains(&self, x: i32, y: i32) -> bool {
        let origin = world_frame(self.ui.logical.0, self.ui.logical.1).1;
        self.minimap
            .as_ref()
            .is_some_and(|mm| mm.map.takes(x - origin.0, y - origin.1))
    }

    fn minimap_order_point(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        let origin = world_frame(self.ui.logical.0, self.ui.logical.1).1;
        self.minimap
            .as_ref()
            .and_then(|mm| mm.map.order_point(x - origin.0, y - origin.1))
    }

    fn minimap_reset_zoom(&mut self, x: i32, y: i32) -> bool {
        let origin = world_frame(self.ui.logical.0, self.ui.logical.1).1;
        self.minimap
            .as_mut()
            .is_some_and(|mm| mm.map.reset_zoom_at(x - origin.0, y - origin.1))
    }

    fn minimap_press(&mut self, x: i32, y: i32, pressed: bool) -> bool {
        let origin = world_frame(self.ui.logical.0, self.ui.logical.1).1;
        let (fx, fy) = (x - origin.0, y - origin.1);
        if !pressed {
            let Some(mm) = self.minimap.as_mut() else {
                return false;
            };
            let was = mm.dragging;
            mm.dragging = false;
            mm.map.release();
            return was;
        }
        if self.mouse_left_down || !self.minimap.as_ref().is_some_and(|mm| mm.map.takes(fx, fy)) {
            return false;
        }
        let shift = self.held_keys.is_down(MythKey::SHIFT);
        let option = self.held_keys.is_down(MythKey::OPTION);
        if option {
            let point = self
                .minimap
                .as_ref()
                .and_then(|mm| mm.map.order_point(fx, fy));
            self.minimap_click_location = point;
            return point.is_none();
        }
        if shift {
            let Some(mm) = self.minimap.as_mut() else {
                return false;
            };
            if self.held_keys.is_down(MythKey::CONTROL) || self.mouse_right_down {
                return mm.map.reset_zoom_at(fx, fy);
            }
            if mm.map.begin_resize(fx, fy) {
                mm.dragging = true;
                return true;
            }
            return false;
        }
        let targeting_order = matches!(
            self.selection_mode(),
            command_bar::SELECTION_MODE_ATTACK_GROUND | command_bar::SELECTION_MODE_SPECIAL
        ) && !self.selected_unit_ids.is_empty()
            && !self.selection_machine.looking();
        if targeting_order {
            let point = self
                .minimap
                .as_ref()
                .and_then(|mm| mm.map.order_point(fx, fy));
            self.minimap_click_location = point;
            return point.is_none();
        }
        let Some(mm) = self.minimap.as_mut() else {
            return false;
        };
        let target = mm.map.click(fx, fy, true);
        mm.dragging = true;
        if let Some(p) = target {
            self.set_observer_location(p);
        }
        true
    }

    fn minimap_drag(&mut self, x: i32, y: i32) {
        let origin = world_frame(self.ui.logical.0, self.ui.logical.1).1;
        let (fx, fy) = (x - origin.0, y - origin.1);
        let Some(mm) = self.minimap.as_mut() else {
            return;
        };
        if mm.map.is_resizing() {
            mm.map.resize_drag(fy);
            return;
        }
        if let Some(p) = mm.map.click(fx, fy, false) {
            self.set_observer_location(p);
        }
    }

    pub(super) fn hud_event(&mut self, event: hud::HudEvent) {
        match event {
            hud::HudEvent::Pause => self.dispatch_press(ControlAction::PauseGame, false),
            hud::HudEvent::Help { open } => {
                if open && self.session_map {
                    self.dialog_ask = Some(DialogAsk::Hints);
                } else {
                    info!(
                        "Help button: hints dialog {}",
                        if open { "open (no session)" } else { "closed" }
                    );
                }
            }
            hud::HudEvent::OverheadMap { shown } => {
                info!("Overhead map {}", if shown { "shown" } else { "hidden" });
                let local = media::local_time(self.sim.current_tick);
                if let Some(mm) = self.minimap.as_mut() {
                    mm.set_visible(shown, local);
                }
            }
            hud::HudEvent::Command { kind } => {
                if let Some(action) = command_bar::bar_action(kind) {
                    let shift = self.held_keys.modifiers().shift;
                    self.bar_action(action, shift);
                }
            }
            hud::HudEvent::Inventory { slot } => {
                let shift = self.held_keys.modifiers().shift;
                self.inventory_select_slot(slot, shift, false);
            }
        }
    }

    pub(crate) fn chat_typing(&self) -> bool {
        self.hud.as_ref().is_some_and(|h| h.console.input.typing())
    }

    fn apply_volume_adjustment(&mut self, down: bool, up: bool, shift: bool) {
        let now_ms = self.machine_clock.elapsed().as_millis() as u32;
        let current = self
            .audio
            .as_ref()
            .map_or(0.0, audio_out::AudioLink::master_volume);
        let Some(adj) = self.volume_adjust.update(down, up, shift, current, now_ms) else {
            return;
        };
        let feedback = if let Some(audio) = self.audio.as_ref() {
            audio.set_master_volume(adj.volume);
            Some(adj)
        } else {
            None
        };
        if let Some(hud) = self.hud.as_mut() {
            let list = hud
                .tags_lookup()
                .get(
                    mandrake_common::FourCC(*b"stli"),
                    audio_out::VOLUME_STRINGS_ID,
                )
                .map(|d| crate::unit_info::string_list(&d));
            let (title, value) = audio_out::volume_feedback_parts(list.as_deref(), feedback);
            let mut prefix = Vec::with_capacity(title.len() + 2);
            prefix.extend_from_slice(&title);
            prefix.extend_from_slice(b": ");
            let mut line = Vec::with_capacity(prefix.len() + value.len());
            line.extend_from_slice(&prefix);
            line.extend_from_slice(&value);
            let now = media::local_time(self.sim.current_tick);
            hud.console_lines.cputs_transient(&prefix, &line, now);
        }
    }

    pub(crate) fn poll_volume_adjustment(&mut self) {
        let (down, up, shift) = if self.dialog_volume_keys.0 || self.dialog_volume_keys.1 {
            self.dialog_volume_keys
        } else {
            (
                self.held_keys.is_down(audio_out::VOLUME_DOWN_KEY),
                self.held_keys.is_down(audio_out::VOLUME_UP_KEY),
                self.held_keys.is_down(MythKey::SHIFT),
            )
        };
        self.apply_volume_adjustment(down, up, shift);
    }

    fn typing_key_myth(&mut self, key: Option<MythKey>, text: Option<&str>, repeat: bool) {
        if let Some(k) =
            key.filter(|&k| k == audio_out::VOLUME_DOWN_KEY || k == audio_out::VOLUME_UP_KEY)
        {
            self.held_keys.press(k);
            if !repeat {
                self.poll_volume_adjustment();
            }
            return;
        }
        if key == Some(MythKey(0)) && !repeat {
            self.dispatch_press(ControlAction::PauseGame, false);
            return;
        }
        if let Some(key) = key {
            if !repeat && key.0 == selection::state::CAPS_LOCK_KEY as u8 {
                self.caps_lock_key.press();
            }
            let backlog = self
                .controls
                .bindings(ControlAction::DisplayChat)
                .iter()
                .any(|b| b.key == key);
            let camera = ControlAction::ALL
                .iter()
                .filter(|a| a.is_held_only())
                .any(|&a| self.controls.bindings(a).iter().any(|b| b.key == key));
            if key == MythKey::SHIFT || (backlog && !camera) {
                self.held_keys.press(key);
            }
            self.update_display_chat((!repeat).then_some(key));
        }
        self.chat_key_myth(key, text);
    }

    fn update_display_chat(&mut self, pressed: Option<MythKey>) {
        let held = self
            .controls
            .is_held(ControlAction::DisplayChat, &self.held_keys);
        let shift_up = pressed.is_some_and(|k| k == UP_ARROW) && self.held_keys.modifiers().shift;
        let caps = self.caps_lock_key.is_down()
            && self.controls.options.caps_lock == crate::controls::CapsLock::ChatBacklog;
        if let Some(hud) = self.hud.as_mut() {
            hud.display_chat_action(held, shift_up, caps);
        }
    }

    fn chat_key_myth(&mut self, key: Option<MythKey>, text: Option<&str>) {
        let Some(key) = key else {
            return;
        };
        let ch = text
            .map(str::as_bytes)
            .filter(|b| b.len() == 1 && (0x20..0x7f).contains(&b[0]))
            .map(|b| b[0]);
        let now = media::local_time(self.sim.current_tick);
        let Some(hud) = self.hud.as_mut() else {
            return;
        };
        let mut input = hud.console.input.clone();
        input.key(key.0, ch, |t| hud.chat_input_fits(t), now);
        if input != hud.console.input {
            hud.console.input = input;
            hud.console.input_changed();
        }
        if !hud.console.input.typing() {
            self.chat_end();
        }
    }

    fn chat_click(&mut self) {
        if !self.chat_typing() {
            return;
        }
        if let Some(hud) = self.hud.as_mut() {
            hud.console.input.click();
        }
        self.chat_end();
    }

    fn chat_end(&mut self) {
        let now = media::local_time(self.sim.current_tick);
        let Some(hud) = self.hud.as_mut() else {
            return;
        };
        let mode = hud.console.selection_mode;
        let entered = hud.console.input.state == crate::console::InputState::Entered;
        let text = std::mem::take(&mut hud.console.input.text);
        hud.console.clear();
        if entered
            && matches!(
                mode,
                command_bar::CHAT_MODE_TEAM | command_bar::CHAT_MODE_ALL
            )
            && !text.is_empty()
        {
            let team = mode == command_bar::CHAT_MODE_TEAM;
            let data = command_bar::chat_command_data(team, &text);
            info!(
                "net: chat {} \"{}\" at tick {}",
                if team { "to the team" } else { "to everyone" },
                String::from_utf8_lossy(&text),
                self.sim.current_tick
            );
            self.sim
                .local_commands
                .push(mandrake_sim::QueuedCommand::Packet(
                    mandrake_rec::CommandPacket::parse(0, 0xff, command_bar::CHAT_COMMAND, &data),
                ));
        }
        self.local_sprites
            .remove_local_sprites(move_marker::RemoveMode::ClearUnlessTimed, now);
        self.sync_freecam_cursor();
    }

    fn bar_action(&mut self, action: command_bar::BarAction, shift: bool) {
        let selection = self.selected_unit_ids.clone();
        let now = media::local_time(self.sim.current_tick);
        let outcome = command_bar::run_bar_action(
            action,
            shift,
            &selection,
            self.selection_machine.looking(),
            &mut self.sim,
            self.hud.as_mut(),
            &mut self.local_sprites,
            &mut self.interface.order_hide,
            now,
        );
        match outcome {
            command_bar::BarOutcome::NotPorted(what) => {
                self.not_implemented.report(what);
            }
            command_bar::BarOutcome::FormationMove(c) => {
                if let Err(e) = move_marker::make_markers(
                    &mut self.local_sprites,
                    &self.sim,
                    &c.unit_ids,
                    c.header,
                    &c.points,
                    move_marker::MarkerKind::Order,
                ) {
                    tracing::warn!("Move markers not made ({e})");
                }
                self.local_sprites
                    .remove_local_sprites(move_marker::RemoveMode::StartTimer, now);
                self.play_unit_voices(&selection, mandrake_tag::MonsterSoundType::MOVE_ORDER);
                command_bar::bar_tail(
                    &mut self.sim,
                    self.hud.as_mut(),
                    &mut self.local_sprites,
                    &mut self.interface.order_hide,
                    &selection,
                    now,
                );
                self.walking_orders.extend(selection.iter().copied());
                info!("Formation movement for {} unit(s): {c:?}", selection.len());
            }
            command_bar::BarOutcome::AllyMode => {
                self.ally_menu_open();
                info!("{action:?} for {} unit(s): AllyMode", selection.len());
            }
            outcome => info!("{action:?} for {} unit(s): {outcome:?}", selection.len()),
        }
        self.sync_freecam_cursor();
    }

    pub(super) fn set_selection(&mut self, mut ids: Vec<u32>) {
        let mut seen = std::collections::HashSet::new();
        ids.retain(|id| seen.insert(*id));
        for u in self.sim.units.values_mut() {
            u.selected = seen.contains(&u.id);
        }
        info!("Selected {} unit(s)", ids.len());
        if ids.is_empty()
            && let Some(h) = self.hud.as_mut()
        {
            h.console.clear();
        }
        self.interface.order_hide.units.clear();
        self.selected_unit_ids = ids;
        self.sync_control_bar_inventory();
    }

    fn select_all(&mut self) {
        let drawn = match self.gpu_state.as_ref() {
            Some(gpu) => drawn_units_in_rect(
                &crate::world_view::myth2::drawn_units(
                    &self.sim,
                    &self.unit_animator,
                    &gpu.rig.sprite_mgr,
                ),
                &self.render_camera,
                &gpu.rig.sprite_mgr,
                (self.width, self.height),
                selection::PixelRect::new(-0x8000, -0x8000, 0x7fff, 0x7fff),
                |_| true,
            ),
            None => Vec::new(),
        };
        let replay = self.sim.engine.mode == 0;
        if let Some(ids) = selection_rules::select_all(
            drawn,
            |id| selection_rules::select_all_eligible(&self.sim.engine, id),
            &self.selected_unit_ids,
            replay,
        ) {
            self.set_selection(ids);
        }
    }

    fn center_selection(&mut self, in_view_test: bool) {
        if self.freecam.active || self.camera_control.user_camera_locked() {
            return;
        }
        let frame = self.camera_frame();
        let observer = self.camera_control.observer(&self.observer, frame);
        let point = {
            let aspect = self.width as f32 / self.height.max(1) as f32;
            let view = self.render_camera.view_proj_matrix(aspect);
            let in_view = |p: (i32, i32, i32)| {
                let c = frame.from_engine([p.0 as f32, p.1 as f32, p.2 as f32]);
                let row = |r: usize| {
                    (0..3).map(|k| view.cols[k][r] * c[k]).sum::<f32>() + view.cols[3][r]
                };
                let (x, y, w) = (row(0), row(1), row(3));
                w > 0.0 && x.abs() <= w && y.abs() <= w
            };
            let test: Option<&dyn Fn((i32, i32, i32)) -> bool> = in_view_test.then_some(&in_view);
            let Some(p) = crate::local_input::selection_focus(
                &self.sim.engine,
                &self.selected_unit_ids,
                observer.zoom_factor(),
                test,
            ) else {
                return;
            };
            p
        };
        let angle = observer.location().facing.wrapping_sub(0x8000);
        self.camera_control.set_observer_focus(
            point,
            angle,
            crate::camera_control::view_slope(self.width, self.height.max(1)),
            self.sim.current_tick as i32,
            &mut self.observer,
            frame,
        );
        let moved = self.camera_control.observer(&self.observer, frame);
        debug!("Center selection on {point:?}: {moved:?}");
        self.place_camera_at_observer();
        self.prev_camera_state = self.camera.current_state();
        self.render_camera = self.camera.clone();
    }
}

impl ClientApp {
    pub(crate) fn redraw(
        &mut self,
        surface: Option<crate::window_surface::FrameSurface<'_>>,
        front_end: Option<&mut dyn mandrake_render::DrawInterface>,
    ) {
        self.poll_volume_adjustment();
        match self.own_pause.take() {
            Some(mut own) if front_end.is_none() && own.is_open() => {
                let actions = own.step(self.dialog_ui().logical);
                if self.own_pause_actions(&mut own, actions) {
                    self.render_frame(surface, Some(own.front_end()));
                } else {
                    self.render_frame(surface, None);
                }
                self.own_pause.set(Some(own));
            }
            own => {
                self.own_pause.set(own);
                self.render_frame(surface, front_end);
            }
        }
        self.sync_freecam_cursor();
        let frame = self.camera_frame();
        self.camera_control.view_built(&self.observer, frame);
    }

    fn open_own_pause(&mut self) {
        let originator = self.net.as_ref().is_some_and(|net| net.is_host());
        let gameplay = self.sim.engine.formation_globals.gameplay_version;
        let data = mandrake_session::Paused {
            network: Some(mandrake_session::screen::NetPause {
                originator,
                rehost_items: originator
                    && !self.sim.game_over()
                    && gameplay > mandrake_common::game_options::GAMEPLAY_1_7_2,
                can_rehost: true,
            }),
            ..mandrake_session::Paused::default()
        };
        let Some(own) = self.own_pause.as_mut() else {
            return;
        };
        info!("Pause dialog open at tick {}", self.sim.current_tick);
        own.open(data);
        self.input_taken();
        self.set_paused(true);
    }

    fn own_pause_actions(
        &mut self,
        own: &mut crate::app::shell_menu::OwnPauseDialog,
        actions: Vec<mandrake_session::Action>,
    ) -> bool {
        for action in actions {
            match action {
                mandrake_session::Action::Resume => {
                    info!("Pause dialog closed at tick {}", self.sim.current_tick);
                    own.close(self.dialog_ui().logical);
                    self.set_paused(false);
                    self.cursor_in_window = own.cursor_in_window;
                    return false;
                }
                mandrake_session::Action::QuitToMenu => {
                    info!("Pause dialog: Quit at tick {}", self.sim.current_tick);
                    own.close(self.dialog_ui().logical);
                    self.set_paused(false);
                    if let Some(net) = self.net.take() {
                        info!("net: leaving the game");
                        net.leave();
                    }
                    self.quit();
                    return false;
                }
                mandrake_session::Action::LastSavedGame
                | mandrake_session::Action::RestartLevel => {
                    let kind = if action == mandrake_session::Action::LastSavedGame {
                        2
                    } else {
                        3
                    };
                    info!("Pause dialog closed at tick {}", self.sim.current_tick);
                    own.close(self.dialog_ui().logical);
                    self.set_paused(false);
                    self.cursor_in_window = own.cursor_in_window;
                    self.force_network_endgame(kind);
                    return false;
                }
                action => info!(?action, "pause dialog: not in a direct window"),
            }
        }
        true
    }

    fn own_pause_event(&mut self, event: &WindowEvent) {
        let mapped = self.event_for_dialog(event);
        let Some(own) = self.own_pause.as_mut() else {
            return;
        };
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.current_cursor_pos = (position.x as f32, position.y as f32);
                own.cursor_in_window = true;
            }
            WindowEvent::CursorLeft { .. } => own.cursor_in_window = false,
            _ => {}
        }
        own.window_event(mapped.as_ref().unwrap_or(event));
        let held = own.held;
        self.key_under_dialog(event, held);
        if let WindowEvent::KeyboardInput {
            event:
                key_event @ KeyEvent {
                    state: ElementState::Pressed,
                    repeat: false,
                    ..
                },
            ..
        } = event
        {
            let mods = binding_modifiers(held);
            let quits = myth_key_for_event(key_event, self.controls.options.system_keyboard_layout)
                .is_some_and(|key| {
                    self.controls
                        .actions_for_press_with(key, mods)
                        .contains(&ControlAction::Quit)
                });
            if quits {
                self.quit();
            }
        }
    }

    fn key_event_myth(&mut self, key: MythKey, state: ElementState, repeat: bool) {
        match state {
            ElementState::Pressed => {
                let held = self.held_keys.modifiers();
                if crate::crash_report::is_bug_bundle_shortcut(key, held) {
                    if !repeat {
                        self.bug_bundle_requested = cfg!(not(target_arch = "wasm32"));
                    }
                    return;
                }
                if let Some(delta) = ui_scale::zoom_key_delta(key, held) {
                    if !repeat {
                        self.adjust_ui_zoom(delta);
                    }
                    return;
                }
                if key == BACKQUOTE_KEY && held.ctrl && held.alt && self.freecam_allowed() {
                    if !repeat {
                        self.toggle_freecam_mode();
                    }
                    return;
                }
                self.held_keys.press(key);
                if key == audio_out::VOLUME_DOWN_KEY || key == audio_out::VOLUME_UP_KEY {
                    if !repeat {
                        self.poll_volume_adjustment();
                    }
                    return;
                }
                if !repeat {
                    if key.0 == selection::state::CAPS_LOCK_KEY as u8 {
                        self.caps_lock_key.press();
                    }
                    self.press_key(key);
                } else {
                    self.repeat_key(key);
                }
            }
            ElementState::Released => {
                self.held_keys.release(key);
                if key == audio_out::VOLUME_DOWN_KEY || key == audio_out::VOLUME_UP_KEY {
                    self.poll_volume_adjustment();
                }
            }
        }
    }

    pub(crate) fn window_event(&mut self, event: WindowEvent) {
        if self
            .own_pause
            .as_ref()
            .is_some_and(crate::app::shell_menu::OwnPauseDialog::is_open)
            && !matches!(event, WindowEvent::Occluded(_) | WindowEvent::Focused(_))
        {
            self.own_pause_event(&event);
            return;
        }
        match event {
            WindowEvent::Occluded(occluded) => {
                if occluded != self.occluded {
                    debug!(
                        "Window {}; rendering {}",
                        if occluded { "occluded" } else { "visible" },
                        if occluded { "paused" } else { "resumed" }
                    );
                }
                self.occluded = occluded;
            }
            WindowEvent::Focused(true) => {
                debug!("window focused at tick {}", self.sim.current_tick);
                self.focused = true;
                self.sync_freecam_cursor();
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.winit_modifiers = modifiers.state();
            }
            WindowEvent::Focused(false) => {
                debug!("window unfocused at tick {}", self.sim.current_tick);
                self.focused = false;
                self.winit_modifiers = winit::keyboard::ModifiersState::empty();
                self.clear_held_input();
                self.sync_freecam_cursor();
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if self.handle_dev_console_key(&event) {
                    return;
                }
                let key = myth_key_for_event(&event, self.controls.options.system_keyboard_layout);
                if event.state == ElementState::Pressed && self.chat_typing() {
                    self.typing_key_myth(key, event.text.as_deref(), event.repeat);
                    return;
                }
                if let Some(key) = key {
                    self.key_event_myth(key, event.state, event.repeat);
                }
                let pressed = event.state == ElementState::Pressed && !event.repeat;
                self.update_display_chat(key.filter(|_| pressed));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if self.dev_console.is_open() {
                    if state == ElementState::Released {
                        match button {
                            MouseButton::Left => self.mouse_left_down = false,
                            MouseButton::Right => self.mouse_right_down = false,
                            _ => {}
                        }
                    }
                    return;
                }
                if self.freecam_mouse_captured() {
                    return;
                }
                let pressed = state == ElementState::Pressed;
                match button {
                    MouseButton::Left => {
                        let (cx, cy) = self
                            .ui
                            .to_logical(self.current_cursor_pos.0, self.current_cursor_pos.1);
                        if self.replay_theater_visible() {
                            let (vw, vh) = (self.ui.logical.0 as i32, self.ui.logical.1 as i32);
                            if pressed {
                                let (consumed, action) =
                                    self.replay_theater.as_mut().map_or((false, None), |t| {
                                        t.state.on_pointer_down(cx as f32, cy as f32, vw, vh)
                                    });
                                if let Some(action) = action {
                                    self.handle_replay_hud_action(action);
                                }
                                if consumed {
                                    return;
                                }
                            } else {
                                let was_dragging = self
                                    .replay_theater
                                    .as_mut()
                                    .is_some_and(|t| t.state.on_pointer_up());
                                let over_hud = !self.mouse_left_down
                                    && self.replay_theater.as_ref().is_some_and(|t| {
                                        t.state.contains_point(cx as f32, cy as f32, vw, vh)
                                    });
                                if was_dragging || over_hud {
                                    return;
                                }
                            }
                        }
                        if let Some(hud) = self.hud.as_mut() {
                            if pressed && !self.mouse_left_down && hud.press(cx, cy) {
                                return;
                            }
                            if !pressed && hud.tracking() {
                                if let Some(event) = hud.release(cx, cy) {
                                    self.hud_event(event);
                                }
                                return;
                            }
                        }
                        if self.minimap_press(cx, cy, pressed) {
                            return;
                        }
                        if pressed {
                            if !self.minimap_contains(cx, cy) {
                                self.minimap_click_location = None;
                            }
                            self.chat_click();
                        }
                        self.mouse_left_down = pressed;
                        if pressed {
                            self.pressed_since_poll.0 = true;
                        }
                    }
                    MouseButton::Right => {
                        let (cx, cy) = self
                            .ui
                            .to_logical(self.current_cursor_pos.0, self.current_cursor_pos.1);
                        if pressed
                            && self.replay_theater_visible()
                            && self.replay_theater.as_ref().is_some_and(|t| {
                                t.state.contains_point(
                                    cx as f32,
                                    cy as f32,
                                    self.ui.logical.0 as i32,
                                    self.ui.logical.1 as i32,
                                )
                            })
                        {
                            return;
                        }
                        if pressed
                            && self.held_keys.is_down(MythKey::SHIFT)
                            && !self.held_keys.is_down(MythKey::OPTION)
                            && self.minimap_reset_zoom(cx, cy)
                        {
                            return;
                        }
                        if pressed {
                            if self.minimap_contains(cx, cy) {
                                let point = self.minimap_order_point(cx, cy);
                                self.minimap_click_location = point;
                                if point.is_none() && !self.controls.options.right_click_through_ui
                                {
                                    return;
                                }
                            } else {
                                self.minimap_click_location = None;
                                if !self.controls.options.right_click_through_ui
                                    && self
                                        .hud
                                        .as_ref()
                                        .is_some_and(|h| h.bar_at(cx, cy).is_some())
                                {
                                    return;
                                }
                            }
                        }
                        self.mouse_right_down = pressed;
                        if pressed {
                            self.chat_click();
                            self.pressed_since_poll.1 = true;
                        }
                    }
                    _ => {}
                }
            }
            WindowEvent::CursorEntered { .. } => self.cursor_in_window = true,
            WindowEvent::CursorLeft { .. } => {
                if self.keep_cursor_in_window() {
                    return;
                }
                self.cursor_in_window = false;
                if let Some(theater) = self.replay_theater.as_mut() {
                    theater.state.hovered_tick = None;
                    theater.state.cursor_pos = None;
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if self.freecam_mouse_captured() {
                    return;
                }
                self.cursor_in_window = true;
                self.current_cursor_pos = (position.x as f32, position.y as f32);
                if self.dev_console.is_open() {
                    return;
                }
                let (ix, iy) = self.ui.to_logical(position.x as f32, position.y as f32);
                if self.replay_theater_visible() {
                    let (vw, vh) = (self.ui.logical.0 as i32, self.ui.logical.1 as i32);
                    let (action, dragging) =
                        self.replay_theater.as_mut().map_or((None, false), |t| {
                            let a = t.state.on_pointer_move(ix as f32, iy as f32, vw, vh);
                            (a, t.state.dragging_scrub)
                        });
                    if let Some(action) = action {
                        self.handle_replay_hud_action(action);
                    }
                    if dragging {
                        return;
                    }
                }
                if let Some(hud) = self.hud.as_mut() {
                    hud.moved(ix, iy);
                }
                if self.minimap.as_ref().is_some_and(|m| m.dragging) {
                    self.minimap_drag(ix, iy);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if self.dev_console.is_open() {
                    let notches = self.wheel_notches.push(delta);
                    if notches != 0 {
                        self.dev_console.handle_mouse_wheel(notches);
                    }
                    return;
                }
                if self.freecam.active {
                    return;
                }
                let notches = self.wheel_notches.push(delta);
                if notches != 0 {
                    let up = notches > 0;
                    let shift = self.held_keys.modifiers().shift;
                    for _ in 0..notches.unsigned_abs() {
                        match self
                            .wheel
                            .notch(up, shift, self.controls.options.mouse_wheel)
                        {
                            WheelEffect::ZoomPreset(zoom_in) => {
                                self.observer.cycle_zoom_preset(zoom_in)
                            }
                            WheelEffect::CyclePresets { up } => {
                                self.selection_machine.presets.wheel_notch(up);
                            }
                            WheelEffect::NotImplemented(controls::MouseWheel::CycleInventory) => {
                                self.cycle_inventory(up);
                            }
                            WheelEffect::NotImplemented(mode) => {
                                let label = match mode {
                                    controls::MouseWheel::Ignored => {
                                        "option mouse_wheel = \"ignored\""
                                    }
                                    controls::MouseWheel::Move => "option mouse_wheel = \"move\"",
                                    controls::MouseWheel::Zoom => "option mouse_wheel = \"zoom\"",
                                    controls::MouseWheel::CyclePresets => {
                                        "option mouse_wheel = \"cycle_presets\""
                                    }
                                    controls::MouseWheel::CycleInventory => {
                                        "option mouse_wheel = \"cycle_inventory\""
                                    }
                                };
                                self.not_implemented.report(label);
                            }
                            WheelEffect::None | WheelEffect::Hold => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn clear_held_input(&mut self) {
        self.held_keys.clear();
        self.dialog_volume_keys = (false, false, false);
        self.volume_adjust.reset();
        self.wheel.clear();
        self.wheel_notches.clear();
        self.observer.stop();
        self.freecam.velocities = [0.0; 3];
        self.mouse_left_down = false;
        self.mouse_right_down = false;
        self.pressed_since_poll = (false, false);
        self.minimap_click_location = None;
        if let Some(hud) = self.hud.as_mut()
            && hud.tracking()
        {
            let _ = hud.release(i32::MIN, i32::MIN);
        }
        if let Some(minimap) = self.minimap.as_mut() {
            minimap.dragging = false;
            minimap.map.release();
        }
        if let Some(theater) = self.replay_theater.as_mut() {
            theater.state.dragging_scrub = false;
            theater.state.hovered_tick = None;
        }
    }

    pub(crate) fn input_taken(&mut self) {
        self.clear_held_input();
        self.cursor_in_window = false;
        self.pending_presses.clear();
        self.sync_freecam_cursor();
    }

    pub(crate) fn take_dialog_ask(&mut self) -> Option<DialogAsk> {
        self.dialog_ask.take()
    }

    pub(crate) fn set_hints_open(&mut self, open: bool) {
        if self.hints_open == Some(open) {
            return;
        }
        let Some(hud) = self.hud.as_mut() else {
            return;
        };
        self.hints_open = Some(open);
        let item = mandrake_tag::hud::status_item::HELP;
        if hud
            .button(hud::BarId::Status, item)
            .is_some_and(|b| (b.state == 1) != open)
        {
            let _ = hud.push(hud::BarId::Status, item);
        }
    }

    pub(crate) fn dialog_ui(&self) -> ui_scale::UiScale {
        self.ui
    }

    pub(crate) fn event_for_dialog(&self, event: &WindowEvent) -> Option<WindowEvent> {
        let WindowEvent::CursorMoved {
            device_id,
            position,
        } = event
        else {
            return None;
        };
        let (x, y) = self
            .dialog_ui()
            .to_logical(position.x as f32, position.y as f32);
        Some(WindowEvent::CursorMoved {
            device_id: *device_id,
            position: PhysicalPosition::new(f64::from(x), f64::from(y)),
        })
    }

    pub(crate) fn key_under_dialog(&mut self, event: &WindowEvent, held: ModifiersState) {
        let WindowEvent::KeyboardInput {
            event: key_event @ KeyEvent { state, repeat, .. },
            ..
        } = event
        else {
            return;
        };
        let Some(key) = myth_key_for_event(key_event, self.controls.options.system_keyboard_layout)
        else {
            return;
        };
        if self.volume_key_under_dialog_myth(key, *state, *repeat, held) {
            return;
        }
        if *state != ElementState::Pressed {
            return;
        }
        self.speed_key_under_dialog_myth(key, held);
        if *repeat {
            return;
        }
        self.zoom_key_under_dialog_myth(key, held);
        self.quicksave_key_under_dialog_myth(key, held);
    }

    fn volume_key_under_dialog_myth(
        &mut self,
        key: MythKey,
        state: ElementState,
        repeat: bool,
        held: ModifiersState,
    ) -> bool {
        if key != audio_out::VOLUME_DOWN_KEY && key != audio_out::VOLUME_UP_KEY {
            return false;
        }
        let pressed = state == ElementState::Pressed;
        if key == audio_out::VOLUME_DOWN_KEY {
            self.dialog_volume_keys.0 = pressed;
        } else {
            self.dialog_volume_keys.1 = pressed;
        }
        self.dialog_volume_keys.2 = held.shift_key();
        if !pressed || !repeat {
            self.poll_volume_adjustment();
        }
        true
    }

    fn speed_key_under_dialog_myth(&mut self, key: MythKey, held: ModifiersState) {
        if self.net.is_none() {
            return;
        }
        let mods = binding_modifiers(held);
        for action in self.controls.actions_for_press_with(key, mods) {
            match action {
                ControlAction::GameSpeedDown => self.adjust_game_speed(false, mods.shift),
                ControlAction::GameSpeedUp => self.adjust_game_speed(true, mods.shift),
                _ => {}
            }
        }
    }

    fn quicksave_key_under_dialog_myth(&mut self, key: MythKey, held: ModifiersState) {
        if !self.session_map || held.shift_key() || held.control_key() {
            return;
        }
        let mods = binding_modifiers(held);
        let quicksave = self
            .controls
            .actions_for_press_with(key, mods)
            .contains(&ControlAction::Quicksave);
        if quicksave {
            self.dialog_ask = Some(DialogAsk::Quicksave);
        }
    }

    fn zoom_key_under_dialog_myth(&mut self, key: MythKey, held: ModifiersState) {
        let held = binding_modifiers(held);
        if let Some(delta) = ui_scale::zoom_key_delta(key, held) {
            self.adjust_ui_zoom(delta);
        }
    }

    pub(crate) fn set_view_drop(&mut self, drop: i32) {
        if let Some(hud) = self.hud.as_mut() {
            hud.set_view_drop(drop);
        }
        if let Some(minimap) = self.minimap.as_mut() {
            minimap.map.view_drop = drop;
        }
    }

    pub(crate) fn input_given(&mut self, facts: WindowFacts) {
        self.cursor_in_window = facts.cursor_in_window;
        self.current_cursor_pos = facts.cursor;
        self.sync_freecam_cursor();
    }

    pub(crate) fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) -> bool {
        self.update_title_tick();
        let local = self.net.is_some().then(|| self.game_speed.polls());
        if let Some(hud) = self.hud.as_mut() {
            hud.set_local_time(local);
        }
        if self.replay_film_ended()
            && let Some(budget) = self.frame_budget.as_mut()
        {
            budget.finish_early();
        }
        if self.frame_budget.as_ref().is_some_and(|b| b.finished()) {
            self.quit();
            return false;
        }
        let now = self.machine_clock.elapsed().as_secs_f64();
        if self.map_end.as_ref().is_some_and(|end| end.finished(now)) {
            self.finish_map();
            return false;
        }
        if self.window.is_none() {
            return false;
        }
        if !self.occluded {
            return true;
        }
        self.update_physics_and_simulation();
        self.poll_volume_adjustment();
        let to_next_tick = (1.0 / 30.0 - self.physics_accumulator).max(0.001);
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + std::time::Duration::from_secs_f32(to_next_tick),
        ));
        false
    }
}

pub(crate) fn toggle_status_bar(hud: &mut hud::Hud, bars: &ViewBars) -> bool {
    let shown = hud.toggle_status_bar();
    bars.set_status_bar(shown);
    shown
}

pub(crate) fn toggle_control_bar(hud: &mut hud::Hud, bars: &ViewBars) -> Option<bool> {
    let shown = hud.toggle_control_bar()?;
    bars.set_control_bar(shown);
    Some(shown)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModelessRoute {
    Dialog,
    Game,
    Both,
}

pub(crate) fn modeless_route(
    event: &WindowEvent,
    pointer: (i32, i32),
    rect: [i32; 4],
    pressed_in_dialog: &mut bool,
    right_click_through_ui: bool,
) -> ModelessRoute {
    let inside = pointer.0 >= rect[0]
        && pointer.0 < rect[0] + rect[2]
        && pointer.1 >= rect[1]
        && pointer.1 < rect[1] + rect[3];
    match event {
        WindowEvent::CursorMoved { .. }
        | WindowEvent::CursorEntered { .. }
        | WindowEvent::CursorLeft { .. } => ModelessRoute::Both,
        WindowEvent::MouseInput {
            button: MouseButton::Right,
            ..
        } if right_click_through_ui => ModelessRoute::Game,
        WindowEvent::MouseInput {
            state: ElementState::Pressed,
            ..
        } => {
            if inside || *pressed_in_dialog {
                *pressed_in_dialog = true;
                ModelessRoute::Dialog
            } else {
                ModelessRoute::Game
            }
        }
        WindowEvent::MouseInput {
            state: ElementState::Released,
            ..
        } => {
            if std::mem::take(pressed_in_dialog) {
                ModelessRoute::Dialog
            } else {
                ModelessRoute::Game
            }
        }
        WindowEvent::MouseWheel { .. } if inside => ModelessRoute::Dialog,
        _ => ModelessRoute::Game,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_leaving_the_window_goes_back_on_the_nearest_edge() {
        let size = (1920, 1080);
        assert_eq!(
            confined_cursor_target((3.0, 500.0), size),
            Some((0.0, 500.0))
        );
        assert_eq!(
            confined_cursor_target((-40.0, 500.0), size),
            Some((0.0, 500.0))
        );
        assert_eq!(
            confined_cursor_target((1917.0, 20.0), size),
            Some((1919.0, 20.0))
        );
        assert_eq!(
            confined_cursor_target((900.0, 1.0), size),
            Some((900.0, 0.0))
        );
        assert_eq!(
            confined_cursor_target((900.0, 1200.0), size),
            Some((900.0, 1079.0))
        );
        assert_eq!(confined_cursor_target((10.0, 10.0), (0, 0)), None);
    }

    #[test]
    fn system_keyboard_layout_switches_between_logical_and_physical_keys() {
        let key_of = |ch: &str, physical: KeyCode, system: bool| {
            myth_key_with_layout(
                &Key::Character(ch.into()),
                KeyLocation::Standard,
                Some(physical),
                system,
            )
        };
        let named = |name: &str| MythKey::from_name(name);

        assert_eq!(key_of("a", KeyCode::KeyQ, true), named("A"));
        assert_eq!(key_of("a", KeyCode::KeyQ, false), named("Q"));
        assert_eq!(key_of("z", KeyCode::KeyW, true), named("Z"));
        assert_eq!(key_of("z", KeyCode::KeyW, false), named("W"));
        assert_eq!(key_of("q", KeyCode::KeyA, true), named("Q"));
        assert_eq!(key_of("q", KeyCode::KeyA, false), named("A"));
        assert_eq!(key_of("w", KeyCode::KeyZ, true), named("W"));
        assert_eq!(key_of("w", KeyCode::KeyZ, false), named("Z"));

        assert_eq!(key_of("z", KeyCode::KeyY, true), named("Z"));
        assert_eq!(key_of("z", KeyCode::KeyY, false), named("Y"));
        assert_eq!(key_of("y", KeyCode::KeyZ, true), named("Y"));
        assert_eq!(key_of("y", KeyCode::KeyZ, false), named("Z"));

        assert_eq!(key_of("C", KeyCode::KeyC, true), named("C"));
        assert_eq!(key_of("+", KeyCode::Equal, true), named("Plus"));
        assert_eq!(key_of("~", KeyCode::Backquote, true), named("Backquote"));

        assert_eq!(key_of("é", KeyCode::Digit2, true), named("2"));
        assert_eq!(key_of("!", KeyCode::Digit1, true), named("1"));
        // AZERTY's number row: `"`, `'`, `-` and `_` are its 3, 4, 6 and 8, not Quote or Minus.
        assert_eq!(key_of("\"", KeyCode::Digit3, true), named("3"));
        assert_eq!(key_of("'", KeyCode::Digit4, true), named("4"));
        assert_eq!(key_of("-", KeyCode::Digit6, true), named("6"));
        assert_eq!(key_of("_", KeyCode::Digit8, true), named("8"));
        assert_eq!(key_of("'", KeyCode::Quote, true), named("Quote"));
        assert_eq!(key_of("-", KeyCode::Minus, true), named("Minus"));

        assert_eq!(
            myth_key_with_layout(
                &Key::Character("0".into()),
                KeyLocation::Numpad,
                Some(KeyCode::Numpad0),
                true,
            ),
            named("Keypad 0")
        );
        assert_eq!(
            myth_key_with_layout(
                &Key::Named(NamedKey::Insert),
                KeyLocation::Numpad,
                Some(KeyCode::Numpad0),
                true,
            ),
            named("Keypad 0")
        );
        assert_eq!(
            myth_key_with_layout(
                &Key::Named(NamedKey::Escape),
                KeyLocation::Standard,
                None,
                true,
            ),
            named("Escape")
        );
    }

    #[test]
    fn pixel_wheel_accumulates_before_emitting_a_notch() {
        let mut wheel = WheelNotches::default();
        let px = |y| MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, y));
        assert_eq!(wheel.push(px(15.0)), 0);
        assert_eq!(wheel.push(px(15.0)), 0);
        assert_eq!(wheel.push(px(15.0)), 1);
        assert_eq!(wheel.push(px(-10.0)), 0);
        assert_eq!(wheel.push(px(-30.0)), -1);
        assert_eq!(wheel.push(MouseScrollDelta::LineDelta(0.0, 2.0)), 1);
        assert_eq!(wheel.push(MouseScrollDelta::LineDelta(0.0, -2.0)), -1);
    }

    #[test]
    fn binding_modifiers_maps_super_to_alt() {
        let mods = binding_modifiers(ModifiersState::SUPER);
        assert!(mods.alt && !mods.ctrl && !mods.shift);
    }

    fn test_client_app() -> ClientApp {
        let cell_width: u16 = 16;
        let cell_height: u16 = 16;
        let total_cells = u32::from(cell_width) * u32::from(cell_height);
        let mesh_tag = mandrake_tag::MeshTag {
            mesh_id: mandrake_common::FourCC::new(*b"test"),
            landscape_tag: mandrake_common::FourCC::new(*b"lnds"),
            media_tag: mandrake_common::FourCC::new(*b"medi"),
            submesh_w: 1,
            submesh_h: 1,
            cell_width,
            cell_height,
            total_cells,
            mesh_offset: 0,
            mesh_size: 0,
            cells: vec![
                mandrake_tag::Myth2Cell {
                    physical_height: 0,
                    normal: 0,
                    flags: 0,
                    first_object_index: -1,
                    media_height: 0,
                    model_index: -1,
                };
                total_cells as usize
            ],
            palette_count: 0,
            palette_offset: 0,
            marker_count: 0,
            marker_offset: 0,
            palettes: Vec::new(),
            markers: Vec::new(),
            string_list_tag: None,
            overhead_tag: None,
            pregame_story_tag: None,
            postgame_tag: None,
            next_mesh_id: None,
            landscape_shading: mandrake_tag::LandscapeShading::default(),
            reverb: None,
        };
        let archive = mandrake_tag::TagArchive::from_monolith_tags("test", Vec::new()).unwrap();
        let sim = mandrake_sim::Simulation::new(0);
        let camera = mandrake_view::camera::Camera::default();
        let controls = crate::controls::Controls::default();
        let observer_constants =
            mandrake_view::camera::myth_observer::ObserverPhysicsConstants::default();
        ClientApp::new(
            mesh_tag,
            mandrake_tag::MeshConnectorList::default(),
            "test".to_string(),
            None,
            archive,
            None,
            sim,
            None,
            1280,
            720,
            camera,
            None,
            crate::scenery::SceneryObjects::default(),
            controls,
            observer_constants,
            None,
        )
    }

    fn key_event(app: &mut ClientApp, code: KeyCode, state: ElementState, repeat: bool) {
        let key = myth_key(code).expect("test keycode maps to MythKey");
        app.key_event_myth(key, state, repeat);
    }

    fn press_freecam_shortcut(app: &mut ClientApp, with_shift: bool) {
        key_event(app, KeyCode::ControlLeft, ElementState::Pressed, false);
        key_event(app, KeyCode::AltLeft, ElementState::Pressed, false);
        if with_shift {
            key_event(app, KeyCode::ShiftLeft, ElementState::Pressed, false);
        }
        key_event(app, KeyCode::Backquote, ElementState::Pressed, false);
        key_event(app, KeyCode::Backquote, ElementState::Released, false);
        if with_shift {
            key_event(app, KeyCode::ShiftLeft, ElementState::Released, false);
        }
        key_event(app, KeyCode::AltLeft, ElementState::Released, false);
        key_event(app, KeyCode::ControlLeft, ElementState::Released, false);
    }

    #[test]
    fn freecam_toggle_shortcuts_preserve_selection() {
        let mut app = test_client_app();
        app.set_selection(vec![42]);
        assert!(!app.freecam.active);

        key_event(&mut app, KeyCode::ControlLeft, ElementState::Pressed, false);
        key_event(&mut app, KeyCode::AltLeft, ElementState::Pressed, false);
        key_event(&mut app, KeyCode::Backquote, ElementState::Pressed, false);
        assert!(app.freecam.active);
        key_event(&mut app, KeyCode::Backquote, ElementState::Pressed, true);
        assert!(app.freecam.active, "key repeat must not toggle back off");
        key_event(&mut app, KeyCode::Backquote, ElementState::Released, false);
        key_event(&mut app, KeyCode::AltLeft, ElementState::Released, false);
        key_event(
            &mut app,
            KeyCode::ControlLeft,
            ElementState::Released,
            false,
        );
        assert_eq!(
            app.selected_unit_ids,
            vec![42],
            "freecam shortcut must not clear unit selection"
        );

        press_freecam_shortcut(&mut app, true);
        assert!(!app.freecam.active);
        assert_eq!(app.selected_unit_ids, vec![42]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn freecam_allowed_in_solo_replay_coop_and_blocked_in_competitive_net() {
        let mut app = test_client_app();
        assert!(app.freecam_allowed());

        app.sim.engine.mode = 0;
        app.sim.engine.game_options &= !mandrake_common::game_options::COOPERATIVE;
        assert!(app.freecam_allowed(), "replays allow freecam");

        let player = mandrake_net::player_data::JoinRequest {
            name: b"Tester".to_vec(),
            password: Vec::new(),
            player: mandrake_net::player_data::PlayerData::new(b"Tester", b"Team", [0; 8]),
        };
        let description = mandrake_session::net::host_description(
            &mandrake_session::Text(b"Test".to_vec()),
            &mandrake_session::Text(Vec::new()),
            0,
        );
        let options = mandrake_net::endpoint::HostOptions {
            player,
            password: Vec::new(),
            description,
        };
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
        let endpoint = mandrake_net::endpoint::Endpoint::host_at(addr, options, 0).unwrap();
        app.net = Some(crate::net_game::NetPlay::new(
            endpoint,
            std::time::Instant::now(),
            false,
        ));
        app.sim.engine.game_options &= !mandrake_common::game_options::COOPERATIVE;
        assert!(!app.freecam_allowed());
        press_freecam_shortcut(&mut app, false);
        assert!(
            !app.freecam.active,
            "competitive network games must block freecam"
        );

        app.sim.engine.game_options |= mandrake_common::game_options::COOPERATIVE;
        assert!(app.freecam_allowed());
        press_freecam_shortcut(&mut app, false);
        assert!(app.freecam.active, "coop network games allow freecam");
    }

    #[test]
    fn freecam_saves_and_restores_normal_and_freecam_positions() {
        let mut app = test_client_app();
        app.observer.set_zoom(-1.0);
        app.place_camera_at_observer();
        let normal_observer = app.observer.clone();
        let eye_before = app.camera.eye_position();
        let yaw_before = app.camera.yaw;
        let pitch_before = app.camera.pitch;

        press_freecam_shortcut(&mut app, false);
        assert!(app.freecam.active);
        let eye_after = app.camera.eye_position();
        for i in 0..3 {
            assert!((eye_after[i] - eye_before[i]).abs() < 1e-4);
        }
        assert!((app.camera.yaw - yaw_before).abs() < 1e-5);
        assert!((app.camera.pitch - pitch_before).abs() < 1e-5);

        app.on_mouse_motion(1.0, 1.0);
        app.on_mouse_motion(20.0, -30.0);
        key_event(&mut app, KeyCode::KeyW, ElementState::Pressed, false);
        key_event(&mut app, KeyCode::KeyE, ElementState::Pressed, false);
        for _ in 0..10 {
            app.step_observer(true);
        }
        key_event(&mut app, KeyCode::KeyW, ElementState::Released, false);
        key_event(&mut app, KeyCode::KeyE, ElementState::Released, false);
        let freecam_observer = app.observer.clone();
        assert_ne!(freecam_observer.origin, normal_observer.origin);

        app.set_observer_location((1024, 1024));
        assert_eq!(app.observer.origin, freecam_observer.origin);
        app.set_selection(vec![42]);
        app.center_selection(false);
        assert_eq!(app.observer.origin, freecam_observer.origin);
        app.dispatch_press(ControlAction::ZoomOut, true);
        assert_eq!(app.observer.zoom, freecam_observer.zoom);

        press_freecam_shortcut(&mut app, false);
        assert!(!app.freecam.active);
        assert_eq!(app.observer, normal_observer);

        press_freecam_shortcut(&mut app, false);
        assert!(app.freecam.active);
        assert_eq!(app.observer, freecam_observer);
    }

    #[test]
    fn freecam_mouse_motion_discards_first_delta_and_respects_capture_guards() {
        let mut app = test_client_app();
        app.controls.options.confine_cursor = true;
        press_freecam_shortcut(&mut app, false);
        assert!(app.freecam_mouse_captured());
        assert!(app.freecam.cursor_captured);
        assert!(
            !app.keep_cursor_in_window(),
            "cursor confinement must bail out while freecam captures the mouse"
        );

        let yaw0 = app.observer.yaw;
        let elev0 = app.observer.base_elevation;
        app.on_mouse_motion(50.0, 25.0);
        assert_eq!(app.observer.yaw, yaw0, "first delta after capture ignored");
        assert_eq!(app.observer.base_elevation, elev0);

        app.on_mouse_motion(10.0, -5.0);
        assert!(
            (app.observer.yaw
                - (yaw0 - 10.0 * mandrake_view::camera::FREECAM_MOUSE_SENSITIVITY)
                    .rem_euclid(core::f32::consts::TAU))
            .abs()
                < 1e-5
        );
        assert!(
            (app.observer.base_elevation
                - (elev0 - 5.0 * mandrake_view::camera::FREECAM_MOUSE_SENSITIVITY))
                .abs()
                < 1e-5
        );

        let yaw1 = app.observer.yaw;
        app.set_paused(true);
        assert!(!app.freecam.cursor_captured);
        app.on_mouse_motion(30.0, 10.0);
        assert_eq!(app.observer.yaw, yaw1, "paused blocks mouse look");
        app.set_paused(false);
        assert!(app.freecam.cursor_captured);
        app.on_mouse_motion(99.0, 99.0);
        assert_eq!(app.observer.yaw, yaw1, "first delta after resume ignored");

        app.window_event(WindowEvent::Focused(false));
        assert!(!app.freecam.cursor_captured);
        app.on_mouse_motion(20.0, 0.0);
        assert_eq!(app.observer.yaw, yaw1, "unfocused blocks mouse look");
        app.window_event(WindowEvent::Focused(true));
        assert!(app.freecam.cursor_captured);

        app.set_dialog_has_input(true);
        assert!(!app.freecam.cursor_captured);
        app.on_mouse_motion(20.0, 0.0);
        assert_eq!(app.observer.yaw, yaw1, "dialog blocks mouse look");
        app.set_dialog_has_input(false);
        assert!(app.freecam.cursor_captured);
    }

    #[test]
    fn freecam_flight_and_render_camera_interpolation() {
        let mut app = test_client_app();
        press_freecam_shortcut(&mut app, false);
        app.observer.yaw = 0.0;
        app.observer.base_elevation = 0.0;
        app.observer.origin = [0.0, 10.0, 0.0];
        app.freecam.prev_eye = app.observer.origin;

        key_event(&mut app, KeyCode::KeyW, ElementState::Pressed, false);
        key_event(&mut app, KeyCode::KeyE, ElementState::Pressed, false);
        key_event(&mut app, KeyCode::ShiftLeft, ElementState::Pressed, false);
        for _ in 0..5 {
            app.freecam.prev_eye = app.observer.origin;
            app.step_observer(true);
        }
        let prev = app.freecam.prev_eye;
        let curr = app.observer.origin;
        assert!(curr[2] < prev[2], "W moves forward along -Z at yaw 0");
        assert!(curr[1] > prev[1], "E moves upward along +Y");

        let tick_interval = 1.0 / 30.0;
        app.physics_accumulator = tick_interval * 0.5;
        app.update_render_camera(tick_interval);
        let rendered_eye = app.render_camera.eye_position();
        for i in 0..3 {
            let expected = (prev[i] + curr[i]) * 0.5;
            assert!(
                (rendered_eye[i] - expected).abs() < 1e-4,
                "axis {i}: got {} != {expected}",
                rendered_eye[i]
            );
        }
    }

    fn minimap_test_app() -> (ClientApp, (i32, i32), (i32, i32)) {
        let mut app = test_client_app();
        app.sim.engine.mode = 1;
        app.sim.engine.local_player = 0;
        app.sim
            .engine
            .players
            .players
            .push(mandrake_sim::players::Player {
                flags: 0,
                field_09: 0,
                team: 0,
                field_0b: 0,
                id: 0,
            });
        app.sim
            .engine
            .players
            .teams
            .push(mandrake_sim::players::Team {
                flags: 0,
                players: 1,
                player: 0,
            });
        app.sim.engine.mesh_cells = (16, 16);
        app.sim.engine.cells =
            mandrake_sim::passability::MeshCells::from_mesh(&app.mesh_tag).into();
        app.sim.engine.monster_definitions.push(
            mandrake_sim::engine_rng::MonsterDefinition::from_bytes(
                mandrake_common::FourCC(*b"test"),
                &[0u8; 0x300],
            )
            .expect("synthetic monster def"),
        );
        app.sim
            .engine
            .monsters
            .push(mandrake_sim::engine_rng::EngineMonster {
                index: 0,
                identifier: 42,
                first_draw: 0,
                definition: 0,
                object: mandrake_sim::engine_rng::EngineObject::new(
                    0,
                    mandrake_common::FourCC(*b"test"),
                ),
                mode: 1,
                anim_state: 0x1a,
                speed: 0,
                position: (0, 0),
                flags: 0,
                flags_8: 0,
                ambient: None,
                unmodelled: None,
                mirrored: false,
                team: 0,
                owner: 0,
                facing: 0,
                impassable: 0,
                neighbours: 0,
                formation: Default::default(),
                cell_link: 0,
                flying_height: 0,
            });
        app.hud = Some(crate::hud::synthetic_hud(1280, 720));
        let tables = [
            crate::minimap::BlipTable {
                shading: vec![0; 256],
                index: [0xff; 20],
            },
            crate::minimap::BlipTable {
                shading: vec![0; 256],
                index: [0xff; 20],
            },
        ];
        let mut overhead = crate::minimap::OverheadMap::from_map(
            vec![1; 100 * 100],
            100,
            100,
            tables,
            (16, 16),
            0,
            (1280, 720),
            false,
        );
        overhead.state = crate::minimap::MapState::Shown;
        overhead.rect = [20, 1100, 120, 1200];
        overhead.overlay.fill(1);
        let origin = world_frame(app.ui.logical.0, app.ui.logical.1).1;
        let click_frame = (1150, 70);
        let click_logical = (click_frame.0 + origin.0, click_frame.1 + origin.1);
        let expected_world = overhead
            .order_point(click_frame.0, click_frame.1)
            .expect("minimap test pixel is active");
        let start = crate::world_view::MinimapStart {
            mesh_cells: (16, 16),
            team_colors: Vec::new(),
            team_mode: false,
            view: crate::world_view::MinimapView {
                visibility: Vec::new(),
                rules: crate::minimap::BlipRules {
                    mode: 1,
                    game_type: 0,
                    game_options: 0,
                    local_team: 0,
                    local_player: 0,
                    team_mode: false,
                    solo_replay: false,
                    allied_selectable: false,
                    alliances: Default::default(),
                },
                local_team: 0,
                game_options: 0,
            },
        };
        let mut mm = crate::minimap::Minimap::from_rgba(
            &vec![0xff; 8 * 8 * 4],
            8,
            8,
            0,
            &start,
            (1280, 720),
        )
        .expect("synthetic minimap");
        mm.map = overhead;
        app.minimap = Some(mm);
        app.set_selection(vec![42]);
        app.current_cursor_pos = (click_logical.0 as f32, click_logical.1 as f32);
        (app, click_logical, expected_world)
    }

    fn mouse_event(app: &mut ClientApp, button: MouseButton, state: ElementState) {
        #[allow(deprecated)]
        app.window_event(WindowEvent::MouseInput {
            device_id: winit::event::DeviceId::dummy(),
            state,
            button,
        });
    }

    #[test]
    fn attack_ground_left_click_on_minimap_orders_minimap_point_without_moving_camera() {
        let (mut app, _, expected_world) = minimap_test_app();
        app.hud.as_mut().unwrap().attack_ground_mode();
        let observer_before = app.observer.origin;

        mouse_event(&mut app, MouseButton::Left, ElementState::Pressed);
        assert_eq!(app.observer.origin, observer_before);
        assert_eq!(app.minimap_click_location, Some(expected_world));

        let action = app.poll_action();
        app.step_selection(action);
        assert_eq!(app.minimap_click_location, None);
        assert!(app.sim.local_commands.iter().any(|cmd| matches!(
            cmd,
            mandrake_sim::QueuedCommand::AttackLocation(loc)
                if (loc.point.0, loc.point.1) == expected_world && loc.unit_ids == vec![42]
        )));
    }

    #[test]
    fn right_click_attack_ground_on_minimap_not_blocked_and_orders_same_tick() {
        let (mut app, _, expected_world) = minimap_test_app();
        app.controls.options.right_click_through_ui = false;
        app.controls.options.right_click = controls::RightClick::AttackGround;
        app.selection_machine.right_click = selection_input::RightClickMode::AttackGround;

        mouse_event(&mut app, MouseButton::Right, ElementState::Pressed);
        assert!(app.mouse_right_down);
        assert_eq!(app.minimap_click_location, Some(expected_world));

        let action = app.poll_action();
        app.step_selection(action);
        assert_eq!(
            app.selection_mode(),
            command_bar::SELECTION_MODE_ATTACK_GROUND
        );
        assert!(app.sim.local_commands.iter().any(|cmd| matches!(
            cmd,
            mandrake_sim::QueuedCommand::AttackLocation(loc)
                if (loc.point.0, loc.point.1) == expected_world && loc.unit_ids == vec![42]
        )));
    }

    #[test]
    fn right_click_gesture_move_on_minimap_orders_move_at_minimap_point_on_release() {
        let (mut app, _, expected_world) = minimap_test_app();
        app.controls.options.right_click_through_ui = false;
        app.controls.options.right_click = controls::RightClick::GestureMove;
        app.selection_machine.right_click = selection_input::RightClickMode::GestureMove;

        mouse_event(&mut app, MouseButton::Right, ElementState::Pressed);
        assert!(app.mouse_right_down);
        assert_eq!(app.minimap_click_location, Some(expected_world));

        let action = app.poll_action();
        app.step_selection(action);
        assert_eq!(
            app.selection_machine.press_pick(),
            selection_input::PressPick::Ground(expected_world)
        );
        assert_eq!(app.minimap_click_location, None);

        mouse_event(&mut app, MouseButton::Right, ElementState::Released);
        let action = app.poll_action();
        app.step_selection(action);
        assert!(app.walking_orders.contains(&42));
        assert!(app.sim.local_commands.iter().any(|cmd| matches!(
            cmd,
            mandrake_sim::QueuedCommand::Movement(m)
                | mandrake_sim::QueuedCommand::MatchedMovement(m, _)
                if m.points == vec![expected_world] && m.unit_ids == vec![42]
        )));
    }

    #[test]
    fn option_left_click_on_minimap_sets_order_point_instead_of_moving_camera() {
        let (mut app, _, expected_world) = minimap_test_app();
        let observer_before = app.observer.origin;
        app.held_keys.press(MythKey::OPTION);

        mouse_event(&mut app, MouseButton::Left, ElementState::Pressed);
        assert_eq!(app.observer.origin, observer_before);
        assert_eq!(app.minimap_click_location, Some(expected_world));
        assert!(app.mouse_left_down);
    }

    #[test]
    fn fast_press_and_release_preserves_minimap_click_location_until_step_selection() {
        let (mut app, _, expected_world) = minimap_test_app();
        app.hud.as_mut().unwrap().attack_ground_mode();

        mouse_event(&mut app, MouseButton::Left, ElementState::Pressed);
        mouse_event(&mut app, MouseButton::Left, ElementState::Released);
        assert_eq!(app.minimap_click_location, Some(expected_world));

        let action = app.poll_action();
        app.step_selection(action);
        assert_eq!(app.minimap_click_location, None);
        assert!(app.sim.local_commands.iter().any(|cmd| matches!(
            cmd,
            mandrake_sim::QueuedCommand::AttackLocation(loc)
                if (loc.point.0, loc.point.1) == expected_world
        )));
    }

    #[test]
    fn normal_left_click_on_minimap_moves_camera_and_does_not_set_order_point() {
        let (mut app, _, _) = minimap_test_app();
        let observer_before = app.observer.origin;

        mouse_event(&mut app, MouseButton::Left, ElementState::Pressed);
        assert_ne!(app.observer.origin, observer_before);
        assert_eq!(app.minimap_click_location, None);
        assert!(!app.mouse_left_down);
    }
}
