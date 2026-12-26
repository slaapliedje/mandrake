//! Keyboard and pointer for m2view: Amiga raw key codes turned into the game's keys, the held
//! keys and the pointer, and the camera's axes from them (the client's controls, from
//! mandrake-hud).

use mandrake_conf::controls::{CapsLock, ControlAction, Controls, HeldKeys, MouseWheel, MythKey};
use mandrake_hud::observer_input::{WheelEffect, WheelState};
use mandrake_hud::selection_input::PollState;
use mandrake_view::camera::myth_observer::ObserverAxes;

/// One queued event from the screen (v4screen.c's `v4_event`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Event {
    pub kind: u8,
    pub code: u8,
    pub x: i16,
    pub y: i16,
}

pub const KEY_DOWN: u8 = 1;
pub const KEY_UP: u8 = 2;
pub const MOVED: u8 = 3;
pub const BUTTON_DOWN: u8 = 4;
pub const BUTTON_UP: u8 = 5;
/// The mouse wheel turned: `code` is the signed number of notches, positive away from the user.
pub const WHEEL: u8 = 6;

const UP_ARROW: u8 = 0x4c;
const CAPS_LOCK: u8 = 0x62;

/// The game's key for an Amiga raw key code (US layout positions), by the names the client's
/// key table uses.
pub fn amiga_key(code: u8) -> Option<MythKey> {
    let name = match code {
        0x00 => "Backquote",
        0x01..=0x09 => return MythKey::from_name(&char::from(b'0' + code).to_string()),
        0x0a => "0",
        0x0b => "Minus",
        0x0c => "Plus",
        0x0d => "Backslash",
        0x0f => "Keypad 0",
        0x10 => "Q",
        0x11 => "W",
        0x12 => "E",
        0x13 => "R",
        0x14 => "T",
        0x15 => "Y",
        0x16 => "U",
        0x17 => "I",
        0x18 => "O",
        0x19 => "P",
        0x1a => "Left Brace",
        0x1b => "Right Brace",
        0x1d => "Keypad 1",
        0x1e => "Keypad 2",
        0x1f => "Keypad 3",
        0x20 => "A",
        0x21 => "S",
        0x22 => "D",
        0x23 => "F",
        0x24 => "G",
        0x25 => "H",
        0x26 => "J",
        0x27 => "K",
        0x28 => "L",
        0x29 => "Semicolon",
        0x2a => "Quote",
        0x2d => "Keypad 4",
        0x2e => "Keypad 5",
        0x2f => "Keypad 6",
        0x31 => "Z",
        0x32 => "X",
        0x33 => "C",
        0x34 => "V",
        0x35 => "B",
        0x36 => "N",
        0x37 => "M",
        0x38 => "Less Than",
        0x39 => "Greater Than",
        0x3a => "Question Mark",
        0x3c => "Keypad Period",
        0x3d => "Keypad 7",
        0x3e => "Keypad 8",
        0x3f => "Keypad 9",
        0x40 => "Space",
        0x41 => "Delete",
        0x42 => "Tab",
        0x43 => "Keypad Enter",
        0x44 => "Return",
        0x45 => "Escape",
        0x46 => "Forward Delete",
        0x4a => "Keypad Minus",
        0x4c => "Up Arrow",
        0x4d => "Down Arrow",
        0x4e => "Right Arrow",
        0x4f => "Left Arrow",
        0x50 => "F1",
        0x51 => "F2",
        0x52 => "F3",
        0x53 => "F4",
        0x54 => "F5",
        0x55 => "F6",
        0x56 => "F7",
        0x57 => "F8",
        0x58 => "F9",
        0x59 => "F10",
        0x5a => "Keypad Clear",
        0x5c => "Keypad Slash",
        0x5d => "Keypad Asterisk",
        0x5e => "Keypad Plus",
        0x5f => "Help",
        0x60 | 0x61 => "Shift",
        0x62 => "Caps Lock",
        0x63 => "Control",
        // Alt and the Amiga keys: the client gives Alt and Command one key.
        0x64..=0x67 => "Alt/Command",
        _ => return None,
    };
    MythKey::from_name(name)
}

/// What the player is holding and where the pointer is.
pub struct Input {
    pub controls: Controls,
    pub keys: HeldKeys,
    /// The pointer, once it has moved (none before: no edge scrolling from a pointer never seen).
    pub pointer: Option<(f32, f32)>,
    pub buttons: u8,
    /// Buttons pressed since the last `poll_state`: a click shorter than a tick still counts.
    pressed: u8,
    /// The actions whose key was pressed this frame, with Shift held or not.
    actions: Vec<(ControlAction, bool)>,
    /// The engine's numbers of the actions pressed since the last tick, whoever took them: a
    /// tutorial's map actions wait for them.
    pressed_ids: Vec<u16>,
    /// Shift+Up Arrow was pressed (the chat backlog stays or goes).
    shift_up: bool,
    /// The wheel's held camera move (zoom or move, by the option), as the client's.
    wheel: WheelState,
    /// The wheel's notches this frame for the zoom presets (Shift+wheel), the preset groups and
    /// the inventory, with their direction (true: away from the user).
    pub zoom_presets: Vec<bool>,
    pub preset_notches: Vec<bool>,
    pub inventory_notches: Vec<bool>,
}

impl Input {
    pub fn new() -> Self {
        Self {
            controls: Controls::defaults(),
            keys: HeldKeys::default(),
            pointer: None,
            buttons: 0,
            pressed: 0,
            actions: Vec::new(),
            pressed_ids: Vec::new(),
            shift_up: false,
            wheel: WheelState::default(),
            zoom_presets: Vec::new(),
            preset_notches: Vec::new(),
            inventory_notches: Vec::new(),
        }
    }

    pub fn handle(&mut self, e: Event) {
        match e.kind {
            KEY_DOWN | KEY_UP => {
                if let Some(k) = amiga_key(e.code) {
                    if e.kind == KEY_DOWN {
                        let mods = self.keys.modifiers();
                        let pressed = self.controls.actions_for_press(k, &self.keys);
                        self.pressed_ids
                            .extend(pressed.iter().filter_map(|a| a.engine_id()));
                        self.shift_up |= e.code == UP_ARROW && mods.shift;
                        // As the client's: quicksave only on its key alone.
                        self.actions.extend(
                            pressed
                                .into_iter()
                                .filter(|&a| {
                                    a != ControlAction::Quicksave || !(mods.shift || mods.ctrl)
                                })
                                .map(|a| (a, mods.shift)),
                        );
                        self.keys.press(k);
                    } else {
                        self.keys.release(k);
                    }
                }
            }
            MOVED => self.pointer = Some((e.x.into(), e.y.into())),
            WHEEL => {
                let n = e.code as i8;
                let shift = self.keys.modifiers().shift;
                for _ in 0..n.unsigned_abs() {
                    let up = n > 0;
                    match self
                        .wheel
                        .notch(up, shift, self.controls.options.mouse_wheel)
                    {
                        WheelEffect::ZoomPreset(z) => self.zoom_presets.push(z),
                        WheelEffect::CyclePresets { up } => self.preset_notches.push(up),
                        WheelEffect::NotImplemented(MouseWheel::CycleInventory) => {
                            self.inventory_notches.push(up)
                        }
                        _ => {}
                    }
                }
            }
            BUTTON_DOWN | BUTTON_UP if e.code < 8 => {
                self.pointer = Some((e.x.into(), e.y.into()));
                if e.kind == BUTTON_DOWN {
                    self.buttons |= 1 << e.code;
                    self.pressed |= 1 << e.code;
                } else {
                    self.buttons &= !(1 << e.code);
                }
            }
            _ => {}
        }
    }

    /// Forget the actions pressed this frame that nothing took.
    pub fn clear_actions(&mut self) {
        self.actions.clear();
        self.pressed_ids.clear();
    }

    /// The engine's numbers of the actions held now or pressed since the last call.
    pub fn take_engine_ids(&mut self) -> Vec<u16> {
        let mut ids = std::mem::take(&mut self.pressed_ids);
        ids.extend(
            ControlAction::ALL
                .iter()
                .filter(|&&a| a.engine_id().is_some() && self.controls.is_held(a, &self.keys))
                .filter_map(|a| a.engine_id()),
        );
        ids
    }

    /// The chat backlog's keys now, for `Hud::display_chat_action`: its key held, Shift+Up Arrow
    /// pressed since the last call, and Caps Lock when the controls give it this job.
    pub fn chat_backlog(&mut self) -> (bool, bool, bool) {
        (
            self.controls
                .is_held(ControlAction::DisplayChat, &self.keys),
            std::mem::take(&mut self.shift_up),
            self.controls.options.caps_lock == CapsLock::ChatBacklog && self.caps_lock(),
        )
    }

    /// Whether Caps Lock is on (its key is "down" while the lamp is lit).
    pub fn caps_lock(&self) -> bool {
        amiga_key(CAPS_LOCK).is_some_and(|k| self.keys.is_down(k))
    }

    /// The wheel's part of the camera's axes this step (it holds a move for a few ticks).
    pub fn wheel_axes(&mut self) -> ObserverAxes {
        self.wheel.tick(self.controls.options.mouse_wheel)
    }

    /// Whether `action`'s key was pressed since the last call (and forget it).
    pub fn take_action(&mut self, action: ControlAction) -> bool {
        let before = self.actions.len();
        self.actions.retain(|&(a, _)| a != action);
        self.actions.len() != before
    }

    /// The pressed actions among `wanted` (taken), with their Shift; the rest stay queued.
    pub fn take_matching(&mut self, wanted: &[ControlAction]) -> Vec<(ControlAction, bool)> {
        let (taken, rest) = std::mem::take(&mut self.actions)
            .into_iter()
            .partition(|(a, _)| wanted.contains(a));
        self.actions = rest;
        taken
    }

    /// Every action pressed this frame and not yet taken, with its Shift.
    pub fn take_presses(&mut self) -> Vec<(ControlAction, bool)> {
        std::mem::take(&mut self.actions)
    }

    /// The camera's axes this tick: the bound keys, and the pointer at a screen edge (not while
    /// the left button is down, as in the client; not at all without `edge_scroll`).
    pub fn axes(&self, width: f32, height: f32, edge_scroll: bool) -> ObserverAxes {
        let keys = mandrake_hud::observer_input::keyboard_axes(&self.controls, &self.keys);
        let edge = match self.pointer {
            Some((x, y)) if edge_scroll && self.buttons & 1 == 0 => {
                mandrake_hud::observer_input::edge_scroll_axes(
                    x,
                    y,
                    width,
                    height,
                    &self.controls.options,
                )
            }
            _ => ObserverAxes::default(),
        };
        mandrake_hud::observer_input::sum_axes(&[keys, edge])
    }
}

impl Input {
    /// The selection machine's input this tick, as the client's `poll_action`: the pointer in
    /// the view window `(top, width, rows)`, the buttons held or pressed since the last poll, the
    /// modifiers and the bound clear-selection and attack-ground keys.
    pub fn poll_state(&mut self, (top, width, rows): (u32, u32, u32)) -> PollState {
        let pressed = core::mem::take(&mut self.pressed);
        let (x, y) = self
            .pointer
            .unwrap_or((width as f32 / 2.0, (top + rows / 2) as f32));
        let clamp = |v: f32, size: u32| v.clamp(0.0, size.saturating_sub(1) as f32) as i16;
        let keys = &self.keys;
        PollState {
            cursor: (clamp(x, width), clamp(y - top as f32, rows)),
            left: (self.buttons | pressed) & 1 != 0,
            right: (self.buttons | pressed) & 2 != 0,
            alt: keys.is_down(MythKey::ALT_COMMAND),
            option: keys.is_down(MythKey::OPTION),
            control: keys.is_down(MythKey::CONTROL),
            shift: keys.is_down(MythKey::SHIFT),
            clear_selection: self.controls.is_held(ControlAction::ClearSelection, keys),
            attack_ground: self.controls.is_held(ControlAction::AttackGround, keys),
        }
    }
}

/// `--play-demo`: a box dragged around the middle of the view at 2 s (from a third of the way
/// down: higher, 22da's view with the control bar starts over water, where a press picks nothing), then a click on the ground
/// below it at 4 s (the default controls move the selection there).
pub fn demo_clicks(width: i16, height: i16) -> Vec<(f32, Event)> {
    let e = |kind, x: i16, y: i16| Event {
        kind,
        code: 0,
        x,
        y,
    };
    let (w, h) = (width, height);
    vec![
        (2.0, e(MOVED, w / 8, h / 3)),
        (2.05, e(BUTTON_DOWN, w / 8, h / 3)),
        (2.3, e(MOVED, w / 2, h / 2)),
        (2.5, e(MOVED, w * 7 / 8, h * 3 / 4)),
        (2.7, e(BUTTON_UP, w * 7 / 8, h * 3 / 4)),
        (4.0, e(MOVED, w / 2, h * 7 / 8)),
        (4.05, e(BUTTON_DOWN, w / 2, h * 7 / 8)),
        (4.15, e(BUTTON_UP, w / 2, h * 7 / 8)),
    ]
}

/// Whether any axis is moving.
pub fn moving(a: &ObserverAxes) -> bool {
    [a.forward, a.left, a.turn_left, a.orbit_left, a.zoom_in]
        .iter()
        .any(|v| *v != 0.0)
}

/// `--camera-demo`: the camera's axes at `t` seconds, for testing it without a keyboard: turn,
/// move forward, zoom in, orbit.
pub fn demo_axes(t: f32) -> ObserverAxes {
    let mut a = ObserverAxes::default();
    match t as u32 {
        2..=3 => a.turn_left = 1.0,
        4..=5 => a.forward = 1.0,
        6..=7 => a.zoom_in = 1.0,
        8..=9 => a.orbit_left = 1.0,
        _ => {}
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_conf::controls::ControlAction;

    #[test]
    fn every_mapped_amiga_key_has_a_myth_key() {
        let named = (0u8..0x78).filter(|&c| amiga_key(c).is_some()).count();
        assert!(named > 90, "{named}");
        assert_eq!(amiga_key(0x45), Some(MythKey::ESCAPE));
        assert_eq!(amiga_key(0x60), Some(MythKey::SHIFT));
        assert_eq!(amiga_key(0x01), MythKey::from_name("1"));
        assert_eq!(amiga_key(0x4c), MythKey::from_name("Up Arrow"));
    }

    #[test]
    fn f5_quicksaves_but_not_with_shift() {
        let key = |i: &mut Input, kind, code| {
            i.handle(Event {
                kind,
                code,
                x: 0,
                y: 0,
            })
        };
        let mut i = Input::new();
        key(&mut i, KEY_DOWN, 0x54);
        key(&mut i, KEY_UP, 0x54);
        assert!(i.take_action(ControlAction::Quicksave));
        assert!(!i.take_action(ControlAction::Quicksave), "taken once");
        key(&mut i, KEY_DOWN, 0x60);
        key(&mut i, KEY_DOWN, 0x54);
        assert!(!i.take_action(ControlAction::Quicksave));
    }

    #[test]
    fn a_tutorial_sees_a_key_tapped_between_ticks_and_one_held() {
        let mut i = Input::new();
        let key = i.controls.bindings(ControlAction::MoveForward)[0].key;
        let code = (0u8..0x78).find(|&c| amiga_key(c) == Some(key)).unwrap();
        let id = ControlAction::MoveForward.engine_id().unwrap();
        let send = |i: &mut Input, kind| {
            i.handle(Event {
                kind,
                code,
                x: 0,
                y: 0,
            })
        };
        send(&mut i, KEY_DOWN);
        send(&mut i, KEY_UP);
        assert_eq!(i.take_engine_ids(), [id], "tapped");
        assert!(i.take_engine_ids().is_empty());
        send(&mut i, KEY_DOWN);
        i.take_engine_ids();
        assert_eq!(i.take_engine_ids(), [id], "still held");
    }

    #[test]
    fn held_keys_and_the_edge_move_the_camera() {
        let mut i = Input::new();
        assert!(!moving(&i.axes(640.0, 480.0, true)));
        i.handle(Event {
            kind: MOVED,
            code: 0,
            x: 320,
            y: 0,
        });
        assert!(
            moving(&i.axes(640.0, 480.0, true)),
            "pointer at the top edge"
        );
        assert!(!moving(&i.axes(640.0, 480.0, false)), "edge scrolling off");
        i.handle(Event {
            kind: MOVED,
            code: 0,
            x: 320,
            y: 240,
        });
        assert!(!moving(&i.axes(640.0, 480.0, true)));
        // A raw code for a key bound to Move Forward.
        let key = i.controls.bindings(ControlAction::MoveForward)[0].key;
        let code = (0u8..0x78).find(|&c| amiga_key(c) == Some(key)).unwrap();
        i.handle(Event {
            kind: KEY_DOWN,
            code,
            x: 0,
            y: 0,
        });
        assert!(moving(&i.axes(640.0, 480.0, true)), "{} held", key.name());
        i.handle(Event {
            kind: KEY_UP,
            code,
            x: 0,
            y: 0,
        });
        assert!(!moving(&i.axes(640.0, 480.0, true)));
    }
}
