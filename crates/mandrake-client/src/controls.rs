use std::collections::BTreeSet;
use std::ops::{Deref, DerefMut};

use mandrake_view::camera::myth_observer::{EDGE_SCROLL_ZONE, ObserverAxes, WHEEL_NOTCH_TICKS};

pub use mandrake_conf::controls::{
    Binding, CapsLock, ControlAction, ControlOptions, Diagnostic, HeldKeys, HorizMouseMovement,
    Modifiers, MouseWheel, MythKey, RightClick, line_of,
};
#[cfg(test)]
pub use mandrake_conf::controls::{PRESETS, TFL_PRESETS};

#[path = "controls_tfl.rs"]
pub(crate) mod tfl;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Controls(pub mandrake_conf::controls::Controls);

impl Deref for Controls {
    type Target = mandrake_conf::controls::Controls;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Controls {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Controls {
    pub fn defaults() -> Self {
        Self(mandrake_conf::controls::Controls::defaults())
    }

    #[cfg(test)]
    pub fn preset(name: &str) -> Option<Self> {
        mandrake_conf::controls::Controls::preset(name).map(Self)
    }

    pub fn with_override(text: &str, source: &str) -> (Self, Vec<Diagnostic>) {
        let (inner, diags) = mandrake_conf::controls::Controls::with_override(text, source);
        (Self(inner), diags)
    }

    pub fn tfl_with_override(text: &str, source: &str) -> (Self, Vec<Diagnostic>) {
        let (inner, diags) = mandrake_conf::controls::Controls::tfl_with_override(text, source);
        (Self(inner), diags)
    }

    pub fn keyboard_axes(&self, keys: &HeldKeys) -> ObserverAxes {
        let on = |a| self.is_held(a, keys);
        let axis = |pos: bool, neg: bool| (pos as u8 as f32) - (neg as u8 as f32);
        let orbit_zoom = on(ControlAction::OrbitZoomModifier);
        let move_fwd = on(ControlAction::MoveForward);
        let move_bwd = on(ControlAction::MoveBackward);
        let turn_l = on(ControlAction::TurnLeft);
        let turn_r = on(ControlAction::TurnRight);
        let orbit_l = on(ControlAction::OrbitLeft);
        let orbit_r = on(ControlAction::OrbitRight);
        let zoom_in = on(ControlAction::ZoomIn);
        let zoom_out = on(ControlAction::ZoomOut);
        ObserverAxes {
            forward: if orbit_zoom {
                0.0
            } else {
                axis(move_fwd, move_bwd)
            },
            left: axis(on(ControlAction::MoveLeft), on(ControlAction::MoveRight)),
            turn_left: if orbit_zoom {
                0.0
            } else {
                axis(turn_l, turn_r)
            },
            orbit_left: axis(
                orbit_l || (orbit_zoom && turn_l),
                orbit_r || (orbit_zoom && turn_r),
            ),
            zoom_in: axis(
                zoom_in || (orbit_zoom && move_fwd),
                zoom_out || (orbit_zoom && move_bwd),
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeScroll {
    pub zone: f32,
    pub ramp: bool,
    pub reverse_axis: bool,
}

impl EdgeScroll {
    pub const MYTH2: Self = Self {
        zone: EDGE_SCROLL_ZONE,
        ramp: true,
        reverse_axis: true,
    };
}

pub fn edge_scroll_axes(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    options: &ControlOptions,
) -> ObserverAxes {
    edge_scroll_axes_as(x, y, width, height, options, &EdgeScroll::MYTH2)
}

pub fn edge_scroll_axes_as(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    options: &ControlOptions,
    edge: &EdgeScroll,
) -> ObserverAxes {
    let zone = edge.zone;
    let mut axes = ObserverAxes::default();
    if !options.enable_mouse_movement || width <= 2.0 * zone || height <= 2.0 * zone {
        return axes;
    }
    let ramp = |d: f32| {
        if edge.ramp {
            (1.0 - d / zone).clamp(0.0, 1.0)
        } else {
            1.0
        }
    };
    let (mut strength, mut forward) = (0.0f32, 0.0f32);
    if y <= zone {
        strength = ramp(y);
        forward = 1.0;
    } else if y >= height - zone {
        strength = ramp(height - y);
        forward = -1.0;
    }
    let mut side = 0.0f32;
    if x <= zone {
        strength = strength.max(ramp(x));
        side = 1.0;
    } else if x >= width - zone {
        strength = strength.max(ramp(width - x));
        side = -1.0;
    }
    if options.horiz_mouse_movement == HorizMouseMovement::Ignored {
        side = 0.0;
    }
    if options.reverse_axis && edge.reverse_axis {
        side = -side;
    }
    axes.forward = forward * strength;
    axes.left = side * strength;
    axes
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelEffect {
    None,
    Hold,
    ZoomPreset(bool),
    CyclePresets { up: bool },
    NotImplemented(MouseWheel),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelState {
    remaining: i32,
}

impl WheelState {
    pub fn notch(&mut self, towards_view: bool, shift: bool, mode: MouseWheel) -> WheelEffect {
        match mode {
            MouseWheel::Ignored => WheelEffect::None,
            MouseWheel::Zoom if shift => {
                self.remaining = 0;
                WheelEffect::ZoomPreset(towards_view)
            }
            MouseWheel::Zoom | MouseWheel::Move => {
                let n = WHEEL_NOTCH_TICKS as i32;
                self.remaining = if towards_view { n } else { -n };
                WheelEffect::Hold
            }
            MouseWheel::CyclePresets => WheelEffect::CyclePresets { up: towards_view },
            other => WheelEffect::NotImplemented(other),
        }
    }

    pub fn tick(&mut self, mode: MouseWheel) -> ObserverAxes {
        let mut axes = ObserverAxes::default();
        let dir = self.remaining.signum() as f32;
        match mode {
            MouseWheel::Zoom => axes.zoom_in = dir,
            MouseWheel::Move => axes.forward = dir,
            _ => {}
        }
        self.remaining -= self.remaining.signum();
        axes
    }

    pub fn clear(&mut self) {
        self.remaining = 0;
    }
}

pub fn sum_axes(parts: &[ObserverAxes]) -> ObserverAxes {
    parts
        .iter()
        .fold(ObserverAxes::default(), |a, b| ObserverAxes {
            forward: a.forward + b.forward,
            left: a.left + b.left,
            turn_left: a.turn_left + b.turn_left,
            orbit_left: a.orbit_left + b.orbit_left,
            zoom_in: a.zoom_in + b.zoom_in,
        })
}

#[derive(Clone, Debug, Default)]
pub struct NotImplementedLog {
    seen: BTreeSet<String>,
}

impl NotImplementedLog {
    pub fn report(&mut self, what: &str) -> bool {
        if self.seen.insert(what.to_string()) {
            tracing::info!("{what} not implemented yet");
            true
        } else {
            false
        }
    }
}

#[path = "user_dirs.rs"]
pub mod user_dirs;

mod native {
    use super::{Controls, Diagnostic};
    use std::path::{Path, PathBuf};

    pub fn load_native(
        conf: Option<&Path>,
        headless: bool,
    ) -> (Controls, Option<PathBuf>, Vec<Diagnostic>) {
        load_file(crate::conf::to_read(conf, headless))
    }

    pub fn load(conf: Option<&Path>, headless: bool) -> (Controls, Option<PathBuf>) {
        let (controls, path, diagnostics) = load_native(conf, headless);
        for d in &diagnostics {
            eprintln!("controls: {d}");
        }
        (controls, path)
    }

    pub(super) fn load_file(path: Option<PathBuf>) -> (Controls, Option<PathBuf>, Vec<Diagnostic>) {
        crate::conf::load_table(
            path,
            &["controls"],
            Controls::defaults,
            Controls::with_override,
        )
    }
}

pub use native::load;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_files_controls_table_is_read() {
        let dir = std::env::temp_dir().join(format!("m2-controls-conf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mandrake.toml");
        std::fs::write(
            &path,
            "[display]\nui_zoom = 150\n\n[controls.bindings]\nmove_forward = \"Up Arrow\"\nnot_an_action = \"W\"\n",
        )
        .unwrap();
        let (controls, used, diags) = native::load_file(Some(path.clone()));
        assert_eq!(used.as_deref(), Some(path.as_path()));
        assert_eq!(
            controls.bindings(ControlAction::MoveForward),
            &[Binding::parse("Up Arrow").unwrap()]
        );
        assert!(diags.iter().any(|d| d.line == Some(6)), "{diags:?}");
        std::fs::remove_dir_all(&dir).unwrap();
        let (controls, used, diags) = native::load_file(Some(path));
        assert_eq!((controls, used), (Controls::defaults(), None));
        assert!(diags[0].message.contains("cannot read"), "{diags:?}");
    }

    fn held(keys: &[&str]) -> HeldKeys {
        let mut h = HeldKeys::default();
        for k in keys {
            h.press(MythKey::from_name(k).unwrap());
        }
        h
    }

    #[test]
    fn test_defaults_match_configure_controls_dialog() {
        let c = Controls::defaults();
        let table: &[(ControlAction, &str)] = &[
            (ControlAction::MoveForward, "W"),
            (ControlAction::MoveBackward, "S"),
            (ControlAction::MoveLeft, "Z"),
            (ControlAction::MoveRight, "X"),
            (ControlAction::TurnLeft, "A"),
            (ControlAction::TurnRight, "D"),
            (ControlAction::OrbitLeft, "Q"),
            (ControlAction::OrbitRight, "E"),
            (ControlAction::ZoomIn, "C"),
            (ControlAction::ZoomOut, "V"),
            (ControlAction::ClearSelection, "Backquote"),
            (ControlAction::RotatePreset, "F"),
            (ControlAction::StopUnits, "Space"),
            (ControlAction::SelectAll, "Return"),
            (ControlAction::ClearPreset, "Delete"),
            (ControlAction::RecallSetPreset, "Alt/Command"),
            (ControlAction::CenterSelection, "H"),
            (ControlAction::ScatterUnits, "B"),
            (ControlAction::RetreatUnits, "R"),
            (ControlAction::AttackGround, "Control"),
            (ControlAction::SpecialAbility, "T"),
            (ControlAction::RenameUnits, "N"),
            (ControlAction::ChatMessage, "Y"),
            (ControlAction::DetachUnits, "Backslash"),
            (ControlAction::GuardUnits, "G"),
            (ControlAction::OverheadMap, "Tab"),
            (ControlAction::PauseGame, "Escape"),
            (ControlAction::DisplayChat, "Up Arrow"),
            (ControlAction::Taunt, "U"),
            (ControlAction::RotateUnitsRight, "Right Arrow"),
            (ControlAction::RotateUnitsLeft, "Left Arrow"),
            (ControlAction::Inventory, "I"),
            (ControlAction::PresetSelection1, "1"),
            (ControlAction::PresetSelection0, "0"),
            (ControlAction::Quit, "Ctrl+Q"),
        ];
        for &(action, key) in table {
            let names: Vec<String> = c.bindings(action).iter().map(|b| b.to_string()).collect();
            assert_eq!(names, vec![key.to_string()], "{}", action.config_name());
        }
        for &a in ControlAction::ALL {
            assert!(!c.bindings(a).is_empty(), "{} unbound", a.config_name());
        }
        let o = c.options;
        assert_eq!(o.right_click, RightClick::GestureMove);
        assert_eq!(o.mouse_wheel, MouseWheel::Zoom);
        assert_eq!(o.caps_lock, CapsLock::SelectionBoxes);
        assert_eq!(o.horiz_mouse_movement, HorizMouseMovement::Move);
        assert!(o.enable_mouse_movement && o.system_keyboard_layout);
        assert!(!o.top_corners_rotate_camera && !o.bottom_corners_orbit_camera && !o.reverse_axis);
        assert!(c.duplicate_warnings("x").is_empty());
    }

    #[test]
    fn test_key_codes_match_engine_table() {
        assert_eq!(MythKey::from_name("W"), Some(MythKey(0x20)));
        assert_eq!(MythKey::from_name("A"), Some(MythKey(0x2d)));
        assert_eq!(MythKey::from_name("Q"), Some(MythKey(0x1f)));
        assert_eq!(MythKey::from_name("Space"), Some(MythKey(0x47)));
        assert_eq!(MythKey::from_name("Escape"), Some(MythKey(0x00)));
        assert_eq!(MythKey::from_name("up arrow"), Some(MythKey(0x48)));
        assert_eq!(MythKey::from_name("Keypad 8"), Some(MythKey(0x5e)));
        assert_eq!(MythKey::from_name("Ctrl"), Some(MythKey::CONTROL));
        assert_eq!(MythKey::from_name("Nope"), None);
        assert_eq!(MythKey(0x63).name(), "Keypad Period");
    }

    #[test]
    fn test_left_handed_preset_and_partial_override() {
        let lh = Controls::preset("left_handed").unwrap();
        assert_eq!(
            lh.bindings(ControlAction::MoveForward)[0].to_string(),
            "Keypad 8"
        );
        assert_eq!(
            lh.bindings(ControlAction::ZoomOut)[0].to_string(),
            "Keypad Minus"
        );
        assert_eq!(
            lh.bindings(ControlAction::SelectAll)[0].to_string(),
            "Return"
        );

        let (c, diags) = Controls::with_override(
            "preset = \"left_handed\"\n[bindings]\nturn_left = \"J\"\n[options]\nreverse_axis = true\n",
            "user.toml",
        );
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(c.bindings(ControlAction::TurnLeft)[0].to_string(), "J");
        assert_eq!(
            c.bindings(ControlAction::MoveForward)[0].to_string(),
            "Keypad 8"
        );
        assert!(c.options.reverse_axis);
        assert_eq!(c.options.mouse_wheel, MouseWheel::Zoom);
    }

    #[test]
    fn test_multiple_bindings_and_unbinding() {
        let (c, diags) = Controls::with_override(
            "[bindings]\nmove_forward = [\"W\", \"Up Arrow\"]\ndisplay_chat = []\nzoom_out = []\n",
            "user.toml",
        );
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(c.bindings(ControlAction::MoveForward).len(), 2);
        assert!(c.bindings(ControlAction::DisplayChat).is_empty());
        assert!(c.is_held(ControlAction::MoveForward, &held(&["Up Arrow"])));
        assert!(!c.is_held(ControlAction::ZoomOut, &held(&["V"])));
    }

    #[test]
    fn test_screenshot_is_bound_and_rebinds() {
        let shots = |c: &Controls, keys: &[&str], key: &str| {
            c.actions_for_press(MythKey::from_name(key).unwrap(), &held(keys))
                .contains(&ControlAction::Screenshot)
        };
        let c = Controls::defaults();
        assert!(shots(&c, &["F13"], "F13"));
        assert!(shots(&c, &["Option", "F12"], "F12"));
        assert!(shots(&c, &["Alt/Command", "F12"], "F12"));
        assert!(!shots(&c, &["F12"], "F12"));

        let (c, diags) =
            Controls::with_override("[bindings]\nscreenshot = \"Ctrl+P\"\n", "user.toml");
        assert!(diags.is_empty(), "{diags:?}");
        assert!(shots(&c, &["Control", "P"], "P"));
        assert!(!shots(&c, &["P"], "P"));
        assert!(!shots(&c, &["F13"], "F13"));
        assert!(!shots(&c, &["Option", "F12"], "F12"));

        let (c, diags) = Controls::with_override("[bindings]\nscreenshot = []\n", "user.toml");
        assert!(diags.is_empty(), "{diags:?}");
        assert!(c.bindings(ControlAction::Screenshot).is_empty());
    }

    #[test]
    fn test_fps_display_is_bound_and_rebinds() {
        let toggles = |c: &Controls, keys: &[&str], key: &str| {
            c.actions_for_press(MythKey::from_name(key).unwrap(), &held(keys))
                .contains(&ControlAction::ToggleFpsDisplay)
        };
        let c = Controls::defaults();
        assert!(toggles(&c, &["Forward Delete"], "Forward Delete"));
        assert!(toggles(&c, &["Shift", "Forward Delete"], "Forward Delete"));
        assert!(toggles(&c, &["Shift", "Delete"], "Delete"));
        assert!(toggles(&c, &["Shift", "Backspace"], "Backspace"));
        assert!(!toggles(&c, &["Delete"], "Delete"));
        assert_eq!(
            c.actions_for_press(MythKey::from_name("Delete").unwrap(), &held(&["Delete"])),
            vec![ControlAction::ClearPreset]
        );
        assert_eq!(ControlAction::ToggleFpsDisplay.engine_id(), None);

        let (c, diags) =
            Controls::with_override("[bindings]\ntoggle_fps_display = \"P\"\n", "user.toml");
        assert!(diags.is_empty(), "{diags:?}");
        assert!(toggles(&c, &["P"], "P"));
        assert!(!toggles(&c, &["Forward Delete"], "Forward Delete"));
        assert!(!toggles(&c, &["Shift", "Delete"], "Delete"));

        let (c, diags) =
            Controls::with_override("[bindings]\ntoggle_fps_display = []\n", "user.toml");
        assert!(diags.is_empty(), "{diags:?}");
        assert!(c.bindings(ControlAction::ToggleFpsDisplay).is_empty());
    }

    #[test]
    fn test_quicksave_is_bound_and_rebinds() {
        let key = |name| MythKey::from_name(name).unwrap();
        for c in [
            Controls::defaults(),
            Controls::preset("left_handed").unwrap(),
        ] {
            assert_eq!(
                c.actions_for_press(key("F5"), &held(&["F5"])),
                vec![ControlAction::Quicksave]
            );
            assert_eq!(
                c.actions_for_press(key("F12"), &held(&["F12"])),
                vec![ControlAction::Quicksave]
            );
            assert_eq!(
                c.actions_for_press(key("F12"), &held(&["Alt/Command", "F12"])),
                vec![ControlAction::Screenshot]
            );
        }
        assert_eq!(ControlAction::Quicksave.engine_id(), None);
        let (c, diags) = Controls::with_override("[bindings]\nquicksave = \"F9\"\n", "user.toml");
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(
            c.actions_for_press(key("F9"), &held(&["F9"])),
            vec![ControlAction::Quicksave]
        );
        assert!(c.actions_for_press(key("F5"), &held(&["F5"])).is_empty());
    }

    #[test]
    fn test_control_bar_toggle_is_bound_and_rebinds() {
        let key = |name| MythKey::from_name(name).unwrap();
        for c in [
            Controls::defaults(),
            Controls::preset("left_handed").unwrap(),
        ] {
            assert_eq!(
                c.bindings(ControlAction::ToggleControlBar)[0].to_string(),
                "Shift+F6"
            );
            assert_eq!(
                c.actions_for_press(key("F6"), &held(&["Shift", "F6"])),
                vec![ControlAction::ToggleControlBar]
            );
            assert!(c.actions_for_press(key("F6"), &held(&["F6"])).is_empty());
        }
        assert_eq!(ControlAction::ToggleControlBar.engine_id(), None);
        let (c, diags) =
            Controls::with_override("[bindings]\ntoggle_control_bar = \"F9\"\n", "user.toml");
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(
            c.actions_for_press(key("F9"), &held(&["F9"])),
            vec![ControlAction::ToggleControlBar]
        );
        assert!(
            c.actions_for_press(key("F6"), &held(&["Shift", "F6"]))
                .is_empty()
        );
    }

    #[test]
    fn test_score_keys_are_bound_and_rebind() {
        let key = |name| MythKey::from_name(name).unwrap();
        for c in [
            Controls::defaults(),
            Controls::preset("left_handed").unwrap(),
        ] {
            assert!(c.is_held(ControlAction::ShowScores, &held(&["F7"])));
            assert!(c.is_held(ControlAction::ShowScores, &held(&["Shift", "F7"])));
            assert!(!c.is_held(ControlAction::ShowScores, &held(&["F6"])));
            assert_eq!(
                c.actions_for_press(key("F7"), &held(&["Shift", "F7"])),
                vec![ControlAction::ToggleScores]
            );
            assert!(
                !c.actions_for_press(key("F7"), &held(&["F7"]))
                    .contains(&ControlAction::ToggleScores)
            );
        }
        assert!(ControlAction::ShowScores.is_held_only());
        assert_eq!(ControlAction::ShowScores.engine_id(), None);
        assert_eq!(ControlAction::ToggleScores.engine_id(), None);
        let (c, diags) = Controls::with_override(
            "[bindings]\nshow_scores = \"F9\"\ntoggle_scores = \"Ctrl+F9\"\n",
            "user.toml",
        );
        assert!(diags.is_empty(), "{diags:?}");
        assert!(c.is_held(ControlAction::ShowScores, &held(&["F9"])));
        assert!(!c.is_held(ControlAction::ShowScores, &held(&["F7"])));
        assert_eq!(
            c.actions_for_press(key("F9"), &held(&["Control", "F9"])),
            vec![ControlAction::ToggleScores]
        );
    }

    #[test]
    fn test_key_bindings_key_is_held_and_rebinds() {
        for c in [
            Controls::defaults(),
            Controls::preset("left_handed").unwrap(),
            Controls::preset("tfl_right_handed").unwrap(),
        ] {
            assert!(c.is_held(ControlAction::ShowKeyBindings, &held(&["F8"])));
            assert!(!c.is_held(ControlAction::ShowKeyBindings, &held(&["F7"])));
        }
        assert!(ControlAction::ShowKeyBindings.is_held_only());
        let (c, diags) =
            Controls::with_override("[bindings]\nshow_key_bindings = \"F9\"\n", "user.toml");
        assert!(diags.is_empty(), "{diags:?}");
        assert!(c.is_held(ControlAction::ShowKeyBindings, &held(&["F9"])));
        assert!(!c.is_held(ControlAction::ShowKeyBindings, &held(&["F8"])));
    }

    #[test]
    fn test_replay_hud_toggle_is_bound_to_f10_and_rebinds() {
        let key = |name| MythKey::from_name(name).unwrap();
        for c in [
            Controls::defaults(),
            Controls::preset("left_handed").unwrap(),
            Controls::preset("tfl_right_handed").unwrap(),
            Controls::preset("tfl_left_handed").unwrap(),
        ] {
            assert_eq!(
                c.bindings(ControlAction::ToggleReplayHud)[0].to_string(),
                "F10"
            );
            assert_eq!(
                c.actions_for_press(key("F10"), &held(&["F10"])),
                vec![ControlAction::ToggleReplayHud]
            );
            assert!(
                !c.actions_for_press(key("F9"), &held(&["F9"]))
                    .contains(&ControlAction::ToggleReplayHud)
            );
        }
        assert!(!ControlAction::ToggleReplayHud.is_held_only());
        assert_eq!(ControlAction::ToggleReplayHud.engine_id(), None);

        let (c, diags) =
            Controls::with_override("[bindings]\ntoggle_replay_hud = \"F11\"\n", "user.toml");
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(
            c.actions_for_press(key("F11"), &held(&["F11"])),
            vec![ControlAction::ToggleReplayHud]
        );
        assert!(c.actions_for_press(key("F10"), &held(&["F10"])).is_empty());
    }

    #[test]
    fn test_fullscreen_toggle_is_bound_and_rebinds() {
        let key = |name| MythKey::from_name(name).unwrap();
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        for c in [
            Controls::defaults(),
            Controls::preset("left_handed").unwrap(),
        ] {
            assert_eq!(
                c.bindings(ControlAction::ToggleFullscreen)[0].to_string(),
                "Alt+F11"
            );
            assert!(c.toggles_fullscreen(key("F11"), alt));
            assert!(!c.toggles_fullscreen(key("F11"), Modifiers::default()));
            assert!(!c.toggles_fullscreen(key("Return"), alt));
            assert_eq!(
                c.actions_for_press(key("Return"), &held(&["Alt/Command", "Return"])),
                vec![ControlAction::SelectAll]
            );
        }
        assert_eq!(ControlAction::ToggleFullscreen.engine_id(), None);

        let (c, diags) = Controls::with_override(
            "[bindings]\ntoggle_fullscreen = \"Alt+Return\"\n",
            "user.toml",
        );
        assert!(diags.is_empty(), "{diags:?}");
        assert!(c.toggles_fullscreen(key("Return"), alt));
        assert!(!c.toggles_fullscreen(key("Return"), Modifiers::default()));
        assert!(!c.toggles_fullscreen(key("F11"), alt));
        assert_eq!(
            c.actions_for_press(key("Return"), &held(&["Option", "Return"])),
            vec![ControlAction::ToggleFullscreen]
        );
        assert_eq!(
            c.actions_for_press(key("Return"), &held(&["Return"])),
            vec![ControlAction::SelectAll]
        );
    }

    #[test]
    fn test_errors_are_located_and_fall_back() {
        let text = "[bindings]\nmove_forward = \"Wx\"\nfly = \"F\"\nturn_left = \"J\"\n\n[options]\nmouse_wheel = \"spin\"\nreverse_axis = 3\nbogus = true\n";
        let (c, diags) = Controls::with_override(text, "user.toml");
        let lines: Vec<(Option<usize>, &str)> =
            diags.iter().map(|d| (d.line, d.message.as_str())).collect();
        assert_eq!(diags.len(), 5, "{lines:?}");
        assert!(
            diags[0].to_string().starts_with("user.toml:2: "),
            "{}",
            diags[0]
        );
        assert!(diags[0].message.contains("unknown key name"));
        assert_eq!(diags[1].line, Some(3));
        assert!(diags[1].message.contains("unknown action `fly`"));
        assert_eq!(diags[2].line, Some(7));
        assert!(diags[2].message.contains("spin"));
        assert_eq!(diags[3].line, Some(8));
        assert_eq!(diags[4].line, Some(9));
        assert_eq!(c.bindings(ControlAction::MoveForward)[0].to_string(), "W");
        assert_eq!(c.bindings(ControlAction::TurnLeft)[0].to_string(), "J");
        assert_eq!(c.options.mouse_wheel, MouseWheel::Zoom);
        assert!(!c.options.reverse_axis);

        let (c, diags) = Controls::with_override("[bindings\nx=", "broken.toml");
        assert_eq!(diags.len(), 1);
        assert!(
            diags[0]
                .to_string()
                .starts_with("broken.toml:1: TOML syntax error")
        );
        assert_eq!(c, Controls::defaults());

        let (_, diags) = Controls::with_override("preset = \"ambidextrous\"\n", "p.toml");
        assert_eq!(diags[0].line, Some(1));
    }

    #[test]
    fn test_duplicate_bindings_are_warned() {
        let (_, diags) = Controls::with_override("[bindings]\nturn_left = \"Q\"\n", "user.toml");
        assert_eq!(diags.len(), 1);
        assert!(diags[0].message.contains("orbit_left") && diags[0].message.contains("turn_left"));
    }

    #[test]
    fn test_binding_parse_and_modifiers() {
        assert_eq!(Binding::parse("Ctrl+Q").unwrap().to_string(), "Ctrl+Q");
        assert_eq!(Binding::parse("shift + c").unwrap().to_string(), "Shift+C");
        assert_eq!(Binding::parse("Ctrl++").unwrap().to_string(), "Ctrl+Plus");
        assert!(Binding::parse("Hyper+Q").is_err());
        assert!(Binding::parse("").is_err());

        let c = Controls::defaults();
        let q = MythKey::from_name("Q").unwrap();
        assert_eq!(
            c.actions_for_press(q, &held(&["Control", "Q"])),
            vec![ControlAction::Quit]
        );
        assert!(
            c.actions_for_press(q, &held(&["Q"]))
                .contains(&ControlAction::OrbitLeft)
        );
        assert!(!c.is_held(ControlAction::Quit, &held(&["Q"])));
        assert!(c.is_held(ControlAction::ZoomIn, &held(&["Shift", "C"])));
        assert!(c.is_held(ControlAction::AttackGround, &held(&["Control"])));
    }

    #[test]
    fn test_held_keys_to_camera_axes() {
        let c = Controls::defaults();
        let axes = |keys: &[&str]| c.keyboard_axes(&held(keys));
        assert_eq!(axes(&["A"]).turn_left, 1.0);
        assert_eq!(axes(&["D"]).turn_left, -1.0);
        assert_eq!(axes(&["Q"]).orbit_left, 1.0);
        assert_eq!(axes(&["E"]).orbit_left, -1.0);
        assert_eq!(axes(&["Z"]).left, 1.0);
        assert_eq!(axes(&["X"]).left, -1.0);
        assert_eq!(axes(&["W"]).forward, 1.0);
        assert_eq!(axes(&["S"]).forward, -1.0);
        assert_eq!(axes(&["C"]).zoom_in, 1.0);
        assert_eq!(axes(&["V"]).zoom_in, -1.0);
        assert_eq!(axes(&["W", "S"]).forward, 0.0);
        let a = axes(&["A"]);
        assert_eq!(
            (a.forward, a.left, a.orbit_left, a.zoom_in),
            (0.0, 0.0, 0.0, 0.0)
        );
        assert_eq!(axes(&["Up Arrow", "Left Arrow"]), ObserverAxes::default());
    }

    #[test]
    fn test_orbit_zoom_modifier_remaps_move_and_turn_to_zoom_and_orbit() {
        let c = Controls::defaults();
        let axes = |keys: &[&str]| c.keyboard_axes(&held(keys));

        assert_eq!(axes(&["Keypad 0"]), ObserverAxes::default());

        let fwd = axes(&["Keypad 0", "W"]);
        assert_eq!(
            (fwd.forward, fwd.zoom_in, fwd.turn_left, fwd.orbit_left),
            (0.0, 1.0, 0.0, 0.0)
        );
        let bwd = axes(&["Keypad 0", "S"]);
        assert_eq!((bwd.forward, bwd.zoom_in), (0.0, -1.0));

        let left = axes(&["Keypad 0", "A"]);
        assert_eq!(
            (left.turn_left, left.orbit_left, left.forward, left.zoom_in),
            (0.0, 1.0, 0.0, 0.0)
        );
        let right = axes(&["Keypad 0", "D"]);
        assert_eq!((right.turn_left, right.orbit_left), (0.0, -1.0));

        let pan = axes(&["Keypad 0", "Z"]);
        assert_eq!((pan.left, pan.orbit_left, pan.zoom_in), (1.0, 0.0, 0.0));
        assert_eq!(axes(&["Keypad 0", "X"]).left, -1.0);

        assert_eq!(axes(&["Keypad 0", "W", "C"]).zoom_in, 1.0);
        assert_eq!(axes(&["Keypad 0", "A", "Q"]).orbit_left, 1.0);
        assert_eq!(axes(&["Keypad 0", "W", "S"]).zoom_in, 0.0);
        assert_eq!(axes(&["Keypad 0", "A", "D"]).orbit_left, 0.0);

        let (rebound, diags) = Controls::with_override(
            "[bindings]\norbit_zoom_modifier = \"Keypad Period\"\n",
            "user.toml",
        );
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(
            rebound
                .keyboard_axes(&held(&["Keypad Period", "W"]))
                .zoom_in,
            1.0
        );
        assert_eq!(
            rebound.keyboard_axes(&held(&["Keypad 0", "W"])).forward,
            1.0
        );

        let (unbound, diags) =
            Controls::with_override("[bindings]\norbit_zoom_modifier = []\n", "user.toml");
        assert!(diags.is_empty(), "{diags:?}");
        let u = unbound.keyboard_axes(&held(&["Keypad 0", "W", "A"]));
        assert_eq!(
            (u.forward, u.turn_left, u.zoom_in, u.orbit_left),
            (1.0, 1.0, 0.0, 0.0)
        );
    }

    #[test]
    fn test_wheel_modes() {
        let mut w = WheelState::default();
        assert_eq!(w.notch(true, false, MouseWheel::Zoom), WheelEffect::Hold);
        for _ in 0..WHEEL_NOTCH_TICKS {
            assert_eq!(w.tick(MouseWheel::Zoom).zoom_in, 1.0);
        }
        assert_eq!(w.tick(MouseWheel::Zoom).zoom_in, 0.0);
        w.notch(false, false, MouseWheel::Zoom);
        assert_eq!(w.tick(MouseWheel::Zoom).zoom_in, -1.0);
        assert_eq!(
            w.notch(true, true, MouseWheel::Zoom),
            WheelEffect::ZoomPreset(true)
        );
        assert_eq!(w.tick(MouseWheel::Zoom), ObserverAxes::default());
        w.notch(true, false, MouseWheel::Move);
        let a = w.tick(MouseWheel::Move);
        assert_eq!((a.forward, a.zoom_in), (1.0, 0.0));
        assert_eq!(w.notch(true, false, MouseWheel::Ignored), WheelEffect::None);
        assert_eq!(
            w.notch(true, false, MouseWheel::CyclePresets),
            WheelEffect::CyclePresets { up: true }
        );
        assert_eq!(
            w.notch(false, true, MouseWheel::CyclePresets),
            WheelEffect::CyclePresets { up: false }
        );
        assert_eq!(
            w.notch(true, false, MouseWheel::CycleInventory),
            WheelEffect::NotImplemented(MouseWheel::CycleInventory)
        );
    }

    #[test]
    fn test_edge_scroll_zones() {
        let o = ControlOptions::default();
        let (w, h) = (800.0, 600.0);
        assert_eq!(
            edge_scroll_axes(400.0, 300.0, w, h, &o),
            ObserverAxes::default()
        );
        assert_eq!(
            edge_scroll_axes(6.0, 300.0, w, h, &o),
            ObserverAxes::default()
        );
        let top = edge_scroll_axes(400.0, 0.0, w, h, &o);
        assert_eq!((top.forward, top.left), (1.0, 0.0));
        let bottom = edge_scroll_axes(400.0, 597.5, w, h, &o);
        assert_eq!(bottom.forward, -0.5);
        let left = edge_scroll_axes(1.0, 300.0, w, h, &o);
        assert!((left.left - 0.8).abs() < 1e-6 && left.forward == 0.0);
        let right = edge_scroll_axes(799.0, 300.0, w, h, &o);
        assert!((right.left + 0.8).abs() < 1e-6);
        let corner = edge_scroll_axes(0.0, 4.0, w, h, &o);
        assert_eq!((corner.forward, corner.left), (1.0, 1.0));
        let rev = ControlOptions {
            reverse_axis: true,
            ..o
        };
        let r = edge_scroll_axes(0.0, 0.0, w, h, &rev);
        assert_eq!((r.forward, r.left), (1.0, -1.0));
        let ign = ControlOptions {
            horiz_mouse_movement: HorizMouseMovement::Ignored,
            ..o
        };
        assert_eq!(edge_scroll_axes(0.0, 300.0, w, h, &ign).left, 0.0);
        let off = ControlOptions {
            enable_mouse_movement: false,
            ..o
        };
        assert_eq!(
            edge_scroll_axes(0.0, 0.0, w, h, &off),
            ObserverAxes::default()
        );
    }

    #[test]
    fn test_sum_axes() {
        let s = sum_axes(&[
            ObserverAxes {
                forward: 1.0,
                ..Default::default()
            },
            ObserverAxes {
                forward: 0.5,
                zoom_in: -1.0,
                ..Default::default()
            },
        ]);
        assert_eq!((s.forward, s.zoom_in), (1.5, -1.0));
        assert_eq!(s.clamped().forward, 1.0);
    }

    #[test]
    fn test_not_implemented_logs_once() {
        let mut log = NotImplementedLog::default();
        assert!(log.report("action scatter_units"));
        assert!(!log.report("action scatter_units"));
        assert!(log.report("action guard_units"));
    }

    #[test]
    fn binding_parse_handles_utf8_and_trailing_plus() {
        let plus = MythKey::from_name("Plus").unwrap();
        assert_eq!(
            Binding::parse("+").unwrap(),
            Binding {
                key: plus,
                modifiers: Modifiers::default(),
            }
        );
        assert_eq!(
            Binding::parse("Ctrl++").unwrap(),
            Binding {
                key: plus,
                modifiers: Modifiers {
                    ctrl: true,
                    shift: false,
                    alt: false,
                },
            }
        );
        assert!(Binding::parse("é+").is_err());
        assert!(Binding::parse("⌘+").is_err());
        assert!(Binding::parse("a+").is_err());
        assert!(Binding::parse("Ctrl+").is_err());
    }
}
