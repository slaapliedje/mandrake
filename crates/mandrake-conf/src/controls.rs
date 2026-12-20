use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::LazyLock;

use mandrake_tag::tfl::Game;

use crate::LEFT_HANDED_TOML;
use crate::controls_tfl as tfl;
use crate::toml_patch::{Value, remove_keys, shipped_table, table_at, with_values};

pub static DEFAULT_CONTROLS_TOML: LazyLock<String> = LazyLock::new(|| shipped_table(&["controls"]));

pub const PRESETS: [&str; 2] = ["right_handed", "left_handed"];
pub const TFL_PRESETS: [&str; 2] = ["tfl_right_handed", "tfl_left_handed"];

pub const KEY_NAMES: [&str; 100] = [
    "Escape",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
    "F13",
    "F14",
    "F15",
    "Backquote",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "0",
    "Minus",
    "Plus",
    "Delete",
    "Tab",
    "Q",
    "W",
    "E",
    "R",
    "T",
    "Y",
    "U",
    "I",
    "O",
    "P",
    "Left Brace",
    "Right Brace",
    "Backslash",
    "Caps Lock",
    "A",
    "S",
    "D",
    "F",
    "G",
    "H",
    "J",
    "K",
    "L",
    "Semicolon",
    "Quote",
    "Return",
    "Shift",
    "Z",
    "X",
    "C",
    "V",
    "B",
    "N",
    "M",
    "Less Than",
    "Greater Than",
    "Question Mark",
    "Control",
    "Option",
    "Alt/Command",
    "Space",
    "Up Arrow",
    "Down Arrow",
    "Left Arrow",
    "Right Arrow",
    "Help",
    "Home",
    "Page Up",
    "Forward Delete",
    "End",
    "Page Down",
    "Keypad Clear",
    "Keypad Equal",
    "Keypad Slash",
    "Keypad Asterisk",
    "Keypad 0",
    "Keypad 1",
    "Keypad 2",
    "Keypad 3",
    "Keypad 4",
    "Keypad 5",
    "Keypad 6",
    "Keypad 7",
    "Keypad 8",
    "Keypad 9",
    "Keypad Minus",
    "Keypad Plus",
    "Keypad Enter",
    "Keypad Period",
];

const KEY_ALIASES: [(&str, u8); 22] = [
    ("Esc", 0x00),
    ("Grave", 0x10),
    ("Tilde", 0x10),
    ("Equal", 0x1c),
    ("Equals", 0x1c),
    ("Backspace", 0x1d),
    ("Enter", 0x38),
    ("Ctrl", 0x44),
    ("Alt", 0x46),
    ("Command", 0x46),
    ("Cmd", 0x46),
    ("Up", 0x48),
    ("Down", 0x49),
    ("Left", 0x4a),
    ("Right", 0x4b),
    ("Insert", 0x4c),
    ("PageUp", 0x4e),
    ("PageDown", 0x51),
    ("Comma", 0x41),
    ("Period", 0x42),
    ("Slash", 0x43),
    ("Apostrophe", 0x37),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MythKey(pub u8);

impl MythKey {
    pub const ESCAPE: Self = Self(0x00);
    pub const SHIFT: Self = Self(0x39);
    pub const CONTROL: Self = Self(0x44);
    pub const OPTION: Self = Self(0x45);
    pub const ALT_COMMAND: Self = Self(0x46);

    pub fn name(self) -> &'static str {
        KEY_NAMES.get(self.0 as usize).copied().unwrap_or("?")
    }

    pub fn from_name(name: &str) -> Option<Self> {
        let norm = |s: &str| {
            s.chars()
                .filter(|c| !c.is_whitespace() && *c != '_')
                .flat_map(char::to_lowercase)
                .collect::<String>()
        };
        let wanted = norm(name);
        if wanted.is_empty() {
            return None;
        }
        KEY_NAMES
            .iter()
            .position(|n| norm(n) == wanted)
            .map(|i| Self(i as u8))
            .or_else(|| {
                KEY_ALIASES
                    .iter()
                    .find(|(n, _)| norm(n) == wanted)
                    .map(|&(_, code)| Self(code))
            })
    }

    pub const fn is_modifier(self) -> bool {
        matches!(
            self,
            Self::SHIFT | Self::CONTROL | Self::OPTION | Self::ALT_COMMAND
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Modifiers {
    fn count(self) -> usize {
        self.ctrl as usize + self.shift as usize + self.alt as usize
    }

    fn satisfied_by(self, held: Modifiers) -> bool {
        (!self.ctrl || held.ctrl) && (!self.shift || held.shift) && (!self.alt || held.alt)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Binding {
    pub key: MythKey,
    pub modifiers: Modifiers,
}

impl Binding {
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let (mods, key) = if text == "+" {
            ("", "Plus")
        } else if let Some(prefix) = text.strip_suffix("++") {
            (prefix, "Plus")
        } else {
            match text.rfind('+') {
                Some(i) if i > 0 => (&text[..i], &text[i + 1..]),
                _ => ("", text),
            }
        };
        let key = MythKey::from_name(key).ok_or_else(|| format!("unknown key name {key:?}"))?;
        let mut modifiers = Modifiers::default();
        for m in mods.split('+').map(str::trim).filter(|m| !m.is_empty()) {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => modifiers.ctrl = true,
                "shift" => modifiers.shift = true,
                "alt" | "option" | "cmd" | "command" | "alt/command" => modifiers.alt = true,
                _ => return Err(format!("unknown modifier {m:?} in {text:?}")),
            }
        }
        Ok(Self { key, modifiers })
    }
}

impl fmt::Display for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.modifiers.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.modifiers.shift {
            f.write_str("Shift+")?;
        }
        if self.modifiers.alt {
            f.write_str("Alt+")?;
        }
        f.write_str(self.key.name())
    }
}

pub fn format_binding_list(bindings: &[Binding]) -> String {
    if bindings.is_empty() {
        return "(Unbound)".to_owned();
    }
    bindings
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ControlsProfile {
    Myth2,
    Tfl,
}

impl ControlsProfile {
    pub const ALL: [Self; 2] = [Self::Myth2, Self::Tfl];

    pub const fn for_game(game: Game) -> Self {
        match game {
            Game::Tfl => Self::Tfl,
            Game::Myth2 | Game::Myth3 => Self::Myth2,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Myth2 => "Myth II / Myth III",
            Self::Tfl => "The Fallen Lords",
        }
    }

    pub const fn table_name(self) -> &'static str {
        match self {
            Self::Myth2 => "[controls]",
            Self::Tfl => "[tfl.controls]",
        }
    }

    pub const fn root_table(self) -> &'static [&'static str] {
        match self {
            Self::Myth2 => &["controls"],
            Self::Tfl => &["tfl", "controls"],
        }
    }

    pub const fn bindings_table(self) -> &'static [&'static str] {
        match self {
            Self::Myth2 => &["controls", "bindings"],
            Self::Tfl => &["tfl", "controls", "bindings"],
        }
    }

    pub const fn options_table(self) -> &'static [&'static str] {
        match self {
            Self::Myth2 => &["controls", "options"],
            Self::Tfl => &["tfl", "controls", "options"],
        }
    }

    pub const fn preset_name(self, preset: LayoutPreset) -> &'static str {
        match (self, preset) {
            (Self::Myth2, LayoutPreset::RightHanded) => PRESETS[0],
            (Self::Myth2, LayoutPreset::LeftHanded) => PRESETS[1],
            (Self::Tfl, LayoutPreset::RightHanded) => TFL_PRESETS[0],
            (Self::Tfl, LayoutPreset::LeftHanded) => TFL_PRESETS[1],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LayoutPreset {
    #[default]
    RightHanded,
    LeftHanded,
}

impl LayoutPreset {
    pub const fn config_name(self) -> &'static str {
        match self {
            Self::RightHanded => "right_handed",
            Self::LeftHanded => "left_handed",
        }
    }

    pub fn parse(raw: &str, profile: ControlsProfile) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        match (profile, lower.as_str()) {
            (_, "right_handed") | (ControlsProfile::Tfl, "tfl_right_handed") => {
                Some(Self::RightHanded)
            }
            (_, "left_handed") | (ControlsProfile::Tfl, "tfl_left_handed") => {
                Some(Self::LeftHanded)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionGroup {
    Camera,
    SelectionAndOrders,
    FormationsPresets,
    GameAndClient,
}

impl ActionGroup {
    pub const ALL: [Self; 4] = [
        Self::Camera,
        Self::SelectionAndOrders,
        Self::FormationsPresets,
        Self::GameAndClient,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Camera => "Camera",
            Self::SelectionAndOrders => "Selection & Orders",
            Self::FormationsPresets => "Formations / Presets (1–0)",
            Self::GameAndClient => "Game & Client Keys",
        }
    }
}

macro_rules! control_actions {
    ($($variant:ident => ($cfg:literal, $engine:expr, $label:literal, $group:ident);)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum ControlAction {
            $($variant,)*
        }

        impl ControlAction {
            pub const ALL: &'static [ControlAction] = &[$(ControlAction::$variant,)*];

            pub const fn config_name(self) -> &'static str {
                match self {
                    $(ControlAction::$variant => $cfg,)*
                }
            }

            pub const fn engine_id(self) -> Option<u16> {
                match self {
                    $(ControlAction::$variant => $engine,)*
                }
            }

            pub const fn label(self) -> &'static str {
                match self {
                    $(ControlAction::$variant => $label,)*
                }
            }

            pub const fn group(self) -> ActionGroup {
                match self {
                    $(ControlAction::$variant => ActionGroup::$group,)*
                }
            }

            pub fn from_config_name(name: &str) -> Option<Self> {
                match name {
                    $($cfg => Some(ControlAction::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

control_actions! {
    MoveForward => ("move_forward", Some(2), "Move Forward", Camera);
    MoveBackward => ("move_backward", Some(3), "Move Backward", Camera);
    MoveLeft => ("move_left", Some(6), "Move Left", Camera);
    MoveRight => ("move_right", Some(7), "Move Right", Camera);
    TurnLeft => ("turn_left", Some(4), "Turn Left", Camera);
    TurnRight => ("turn_right", Some(5), "Turn Right", Camera);
    OrbitLeft => ("orbit_left", Some(0), "Orbit Left", Camera);
    OrbitRight => ("orbit_right", Some(1), "Orbit Right", Camera);
    ZoomIn => ("zoom_in", Some(8), "Zoom In", Camera);
    ZoomOut => ("zoom_out", Some(9), "Zoom Out", Camera);
    ClearSelection => ("clear_selection", Some(10), "Clear Selection", SelectionAndOrders);
    RotatePreset => ("rotate_preset", Some(11), "Rotate Preset", SelectionAndOrders);
    StopUnits => ("stop_units", Some(12), "Stop Units", SelectionAndOrders);
    SelectAll => ("select_all", Some(13), "Select All", SelectionAndOrders);
    ClearPreset => ("clear_preset", Some(14), "Clear Preset", SelectionAndOrders);
    RecallSetPreset => ("recall_set_preset", Some(15), "Recall / Set Preset (Modifier)", SelectionAndOrders);
    CenterSelection => ("center_selection", Some(16), "Center Selection", SelectionAndOrders);
    ScatterUnits => ("scatter_units", Some(17), "Scatter Units", SelectionAndOrders);
    RetreatUnits => ("retreat_units", Some(18), "Retreat Units", SelectionAndOrders);
    AttackGround => ("attack_ground", Some(19), "Attack Ground (Modifier)", SelectionAndOrders);
    SpecialAbility => ("special_ability", Some(20), "Special Ability", SelectionAndOrders);
    RenameUnits => ("rename_units", Some(21), "Rename Units", SelectionAndOrders);
    ChatMessage => ("chat_message", Some(22), "Chat Message", GameAndClient);
    DetachUnits => ("detach_units", Some(23), "Detach Units", SelectionAndOrders);
    GuardUnits => ("guard_units", Some(24), "Guard Units", SelectionAndOrders);
    OverheadMap => ("overhead_map", Some(30), "Overhead Map", GameAndClient);
    PauseGame => ("pause_game", Some(31), "Pause Game", GameAndClient);
    DisplayChat => ("display_chat", Some(33), "Display Chat", GameAndClient);
    Taunt => ("taunt", Some(50), "Taunt", SelectionAndOrders);
    RotateUnitsRight => ("rotate_units_right", Some(51), "Rotate Units Right", SelectionAndOrders);
    RotateUnitsLeft => ("rotate_units_left", Some(52), "Rotate Units Left", SelectionAndOrders);
    Inventory => ("inventory", Some(53), "Inventory", SelectionAndOrders);
    PresetSelection1 => ("preset_selection_1", Some(25), "Preset Selection 1", FormationsPresets);
    PresetSelection2 => ("preset_selection_2", Some(25), "Preset Selection 2", FormationsPresets);
    PresetSelection3 => ("preset_selection_3", Some(25), "Preset Selection 3", FormationsPresets);
    PresetSelection4 => ("preset_selection_4", Some(25), "Preset Selection 4", FormationsPresets);
    PresetSelection5 => ("preset_selection_5", Some(25), "Preset Selection 5", FormationsPresets);
    PresetSelection6 => ("preset_selection_6", Some(25), "Preset Selection 6", FormationsPresets);
    PresetSelection7 => ("preset_selection_7", Some(25), "Preset Selection 7", FormationsPresets);
    PresetSelection8 => ("preset_selection_8", Some(25), "Preset Selection 8", FormationsPresets);
    PresetSelection9 => ("preset_selection_9", Some(25), "Preset Selection 9", FormationsPresets);
    PresetSelection0 => ("preset_selection_0", Some(25), "Preset Selection 0", FormationsPresets);
    FormBreakAlliance => ("form_break_alliance", Some(32), "Form / Break Alliance", SelectionAndOrders);
    OrbitZoomModifier => ("orbit_zoom_modifier", Some(48), "Orbit / Zoom Modifier", Camera);
    Quit => ("quit", None, "Quit Client", GameAndClient);
    GameSpeedDown => ("game_speed_down", None, "Game Speed Down", GameAndClient);
    GameSpeedUp => ("game_speed_up", None, "Game Speed Up", GameAndClient);
    Screenshot => ("screenshot", None, "Screenshot", GameAndClient);
    ToggleFpsDisplay => ("toggle_fps_display", None, "Toggle FPS Display", GameAndClient);
    ToggleFullscreen => ("toggle_fullscreen", None, "Toggle Fullscreen", GameAndClient);
    Quicksave => ("quicksave", None, "Quicksave", GameAndClient);
    ToggleStatusBar => ("toggle_status_bar", None, "Toggle Status Bar", GameAndClient);
    ToggleControlBar => ("toggle_control_bar", None, "Toggle Control Bar", GameAndClient);
    ShowScores => ("show_scores", None, "Show Scores (Held)", GameAndClient);
    ToggleScores => ("toggle_scores", None, "Toggle Scores", GameAndClient);
    ShowKeyBindings => ("show_key_bindings", None, "Show Key Bindings (Held)", GameAndClient);
    ToggleReplayHud => ("toggle_replay_hud", None, "Toggle Replay HUD", GameAndClient);
    DarkenLighting => ("darken_lighting", None, "Darken Night Lighting", GameAndClient);
    BrightenLighting => ("brighten_lighting", None, "Brighten Night Lighting", GameAndClient);
}

pub const LEFT_HANDED_CAMERA_BINDINGS: [(ControlAction, &str); 10] = [
    (ControlAction::MoveForward, "Keypad 8"),
    (ControlAction::MoveBackward, "Keypad 5"),
    (ControlAction::MoveLeft, "Keypad 1"),
    (ControlAction::MoveRight, "Keypad 3"),
    (ControlAction::TurnLeft, "Keypad 4"),
    (ControlAction::TurnRight, "Keypad 6"),
    (ControlAction::OrbitLeft, "Keypad 7"),
    (ControlAction::OrbitRight, "Keypad 9"),
    (ControlAction::ZoomIn, "Keypad Plus"),
    (ControlAction::ZoomOut, "Keypad Minus"),
];

pub const RIGHT_HANDED_CAMERA_BINDINGS: [(ControlAction, &str); 10] = [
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
];

impl ControlAction {
    pub const PRESET_SELECTIONS: [ControlAction; 10] = [
        ControlAction::PresetSelection1,
        ControlAction::PresetSelection2,
        ControlAction::PresetSelection3,
        ControlAction::PresetSelection4,
        ControlAction::PresetSelection5,
        ControlAction::PresetSelection6,
        ControlAction::PresetSelection7,
        ControlAction::PresetSelection8,
        ControlAction::PresetSelection9,
        ControlAction::PresetSelection0,
    ];

    pub fn preset_index(self) -> Option<usize> {
        Self::PRESET_SELECTIONS.iter().position(|&a| a == self)
    }

    pub fn is_held_only(self) -> bool {
        matches!(
            self,
            ControlAction::MoveForward
                | ControlAction::MoveBackward
                | ControlAction::MoveLeft
                | ControlAction::MoveRight
                | ControlAction::TurnLeft
                | ControlAction::TurnRight
                | ControlAction::OrbitLeft
                | ControlAction::OrbitRight
                | ControlAction::AttackGround
                | ControlAction::RecallSetPreset
                | ControlAction::OrbitZoomModifier
                | ControlAction::ShowScores
                | ControlAction::ShowKeyBindings
        )
    }

    pub fn preset_default_bindings(
        self,
        profile: ControlsProfile,
        preset: LayoutPreset,
    ) -> Vec<Binding> {
        Controls::preset_cached(profile, preset)
            .bindings(self)
            .to_vec()
    }
}

macro_rules! option_enum {
    ($name:ident { $($variant:ident => ($cfg:literal, $label:literal),)* }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name {
            $($variant,)*
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];
            pub const VALUES: &'static [&'static str] = &[$($cfg,)*];

            pub fn parse(raw: &str) -> Option<Self> {
                match raw.trim().to_ascii_lowercase().as_str() {
                    $($cfg => Some(Self::$variant),)*
                    _ => None,
                }
            }

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $cfg,)*
                }
            }

            pub const fn label(self) -> &'static str {
                match self {
                    $(Self::$variant => $label,)*
                }
            }
        }
    };
}

option_enum! {
    RightClick {
        Ignored => ("ignored", "Ignored"),
        GestureMove => ("gesture_move", "Gesture Move"),
        AttackGround => ("attack_ground", "Attack Ground"),
        DeselectUnits => ("deselect_units", "Deselect Units"),
    }
}

option_enum! {
    MouseWheel {
        Ignored => ("ignored", "Ignored"),
        Move => ("move", "Move"),
        Zoom => ("zoom", "Zoom"),
        CyclePresets => ("cycle_presets", "Cycle Presets"),
        CycleInventory => ("cycle_inventory", "Cycle Inventory"),
    }
}

option_enum! {
    CapsLock {
        Ignored => ("ignored", "Ignored"),
        SelectionBoxes => ("selection_boxes", "Selection Boxes"),
        HealthBars => ("health_bars", "Health Bars"),
        PlayerStats => ("player_stats", "Player Stats"),
        ChatBacklog => ("chat_backlog", "Chat Backlog"),
    }
}

option_enum! {
    HorizMouseMovement {
        Ignored => ("ignored", "Ignored"),
        Move => ("move", "Move (Pan)"),
        Rotate => ("rotate", "Rotate"),
        Orbit => ("orbit", "Orbit"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlOptions {
    pub right_click: RightClick,
    pub mouse_wheel: MouseWheel,
    pub caps_lock: CapsLock,
    pub horiz_mouse_movement: HorizMouseMovement,
    pub enable_mouse_movement: bool,
    pub confine_cursor: bool,
    pub top_corners_rotate_camera: bool,
    pub bottom_corners_orbit_camera: bool,
    pub reverse_axis: bool,
    pub left_click_doesnt_gesture: bool,
    pub tfl_mouse_actions: bool,
    pub use_control_bar_inventory: bool,
    pub alternate_preset_recall: bool,
    pub right_click_through_ui: bool,
    pub tilde_ignores_inventory: bool,
    pub system_keyboard_layout: bool,
    pub alternate_unit_selection: bool,
    pub modern_mouse_controls: bool,
}

impl Default for ControlOptions {
    fn default() -> Self {
        Self::defaults(ControlsProfile::Myth2)
    }
}

impl ControlOptions {
    pub const fn defaults(profile: ControlsProfile) -> Self {
        Self {
            right_click: match profile {
                ControlsProfile::Myth2 => RightClick::GestureMove,
                ControlsProfile::Tfl => RightClick::AttackGround,
            },
            mouse_wheel: MouseWheel::Zoom,
            caps_lock: CapsLock::SelectionBoxes,
            horiz_mouse_movement: HorizMouseMovement::Move,
            enable_mouse_movement: true,
            confine_cursor: true,
            top_corners_rotate_camera: false,
            bottom_corners_orbit_camera: false,
            reverse_axis: false,
            left_click_doesnt_gesture: false,
            tfl_mouse_actions: false,
            use_control_bar_inventory: false,
            alternate_preset_recall: false,
            right_click_through_ui: false,
            tilde_ignores_inventory: false,
            system_keyboard_layout: true,
            alternate_unit_selection: false,
            modern_mouse_controls: false,
        }
    }

    pub fn bool_mut(&mut self, name: &str) -> Option<&mut bool> {
        Some(match name {
            "enable_mouse_movement" => &mut self.enable_mouse_movement,
            "confine_cursor" => &mut self.confine_cursor,
            "top_corners_rotate_camera" => &mut self.top_corners_rotate_camera,
            "bottom_corners_orbit_camera" => &mut self.bottom_corners_orbit_camera,
            "reverse_axis" => &mut self.reverse_axis,
            "left_click_doesnt_gesture" => &mut self.left_click_doesnt_gesture,
            "tfl_mouse_actions" => &mut self.tfl_mouse_actions,
            "use_control_bar_inventory" => &mut self.use_control_bar_inventory,
            "alternate_preset_recall" => &mut self.alternate_preset_recall,
            "right_click_through_ui" => &mut self.right_click_through_ui,
            "tilde_ignores_inventory" => &mut self.tilde_ignores_inventory,
            "system_keyboard_layout" => &mut self.system_keyboard_layout,
            "alternate_unit_selection" => &mut self.alternate_unit_selection,
            "modern_mouse_controls" => &mut self.modern_mouse_controls,
            _ => return None,
        })
    }

    pub fn set_enum(
        &mut self,
        name: &str,
        value: &str,
    ) -> Option<Result<(), &'static [&'static str]>> {
        fn set<T: Copy>(
            slot: &mut T,
            v: Option<T>,
            values: &'static [&'static str],
        ) -> Result<(), &'static [&'static str]> {
            v.map(|v| *slot = v).ok_or(values)
        }
        Some(match name {
            "right_click" => set(
                &mut self.right_click,
                RightClick::parse(value),
                RightClick::VALUES,
            ),
            "mouse_wheel" => set(
                &mut self.mouse_wheel,
                MouseWheel::parse(value),
                MouseWheel::VALUES,
            ),
            "caps_lock" => set(
                &mut self.caps_lock,
                CapsLock::parse(value),
                CapsLock::VALUES,
            ),
            "horiz_mouse_movement" => set(
                &mut self.horiz_mouse_movement,
                HorizMouseMovement::parse(value),
                HorizMouseMovement::VALUES,
            ),
            _ => return None,
        })
    }

    pub fn toml_entries(&self) -> [(&'static str, Value); 18] {
        [
            ("right_click", Value::from(self.right_click.as_str())),
            ("mouse_wheel", Value::from(self.mouse_wheel.as_str())),
            ("caps_lock", Value::from(self.caps_lock.as_str())),
            (
                "horiz_mouse_movement",
                Value::from(self.horiz_mouse_movement.as_str()),
            ),
            (
                "enable_mouse_movement",
                Value::from(self.enable_mouse_movement),
            ),
            ("confine_cursor", Value::from(self.confine_cursor)),
            (
                "top_corners_rotate_camera",
                Value::from(self.top_corners_rotate_camera),
            ),
            (
                "bottom_corners_orbit_camera",
                Value::from(self.bottom_corners_orbit_camera),
            ),
            ("reverse_axis", Value::from(self.reverse_axis)),
            (
                "left_click_doesnt_gesture",
                Value::from(self.left_click_doesnt_gesture),
            ),
            ("tfl_mouse_actions", Value::from(self.tfl_mouse_actions)),
            (
                "use_control_bar_inventory",
                Value::from(self.use_control_bar_inventory),
            ),
            (
                "alternate_preset_recall",
                Value::from(self.alternate_preset_recall),
            ),
            (
                "right_click_through_ui",
                Value::from(self.right_click_through_ui),
            ),
            (
                "tilde_ignores_inventory",
                Value::from(self.tilde_ignores_inventory),
            ),
            (
                "system_keyboard_layout",
                Value::from(self.system_keyboard_layout),
            ),
            (
                "alternate_unit_selection",
                Value::from(self.alternate_unit_selection),
            ),
            (
                "modern_mouse_controls",
                Value::from(self.modern_mouse_controls),
            ),
        ]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub source: String,
    pub line: Option<usize>,
    pub message: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(f, "{}:{}: {}", self.source, line, self.message),
            None => write!(f, "{}: {}", self.source, self.message),
        }
    }
}

pub fn line_of(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].matches('\n').count() + 1
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Controls {
    bindings: BTreeMap<ControlAction, Vec<Binding>>,
    pub options: ControlOptions,
}

impl Default for Controls {
    fn default() -> Self {
        Self::defaults()
    }
}

static CACHED_PRESETS: LazyLock<[Controls; 4]> = LazyLock::new(|| {
    [
        Controls::preset(PRESETS[0]).expect("right_handed preset"),
        Controls::preset(PRESETS[1]).expect("left_handed preset"),
        Controls::preset(TFL_PRESETS[0]).expect("tfl_right_handed preset"),
        Controls::preset(TFL_PRESETS[1]).expect("tfl_left_handed preset"),
    ]
});

impl Controls {
    pub fn defaults() -> Self {
        let mut controls = Self {
            bindings: BTreeMap::new(),
            options: ControlOptions::default(),
        };
        let diags = controls.apply_toml(&DEFAULT_CONTROLS_TOML, "<defaults>", false);
        debug_assert!(diags.is_empty(), "shipped defaults are invalid: {diags:?}");
        controls
    }

    pub fn preset(name: &str) -> Option<Self> {
        let mut controls = Self::defaults();
        match name {
            "right_handed" => {}
            "left_handed" => {
                controls.apply_toml(LEFT_HANDED_TOML, "<left_handed>", false);
            }
            "tfl_right_handed" => {
                let set = tfl::bindings_toml(&tfl::RIGHT_HANDED);
                controls.apply_toml(&set, "<TFL Right Handed>", false);
                controls.apply_toml(tfl::PRESET_OPTIONS, "<TFL options>", false);
            }
            "tfl_left_handed" => {
                let set = tfl::bindings_toml(&tfl::left_handed());
                controls.apply_toml(&set, "<TFL Left Handed>", false);
                controls.apply_toml(tfl::PRESET_OPTIONS, "<TFL options>", false);
            }
            _ => return None,
        }
        Some(controls)
    }

    pub fn preset_cached(profile: ControlsProfile, preset: LayoutPreset) -> &'static Self {
        let idx = match (profile, preset) {
            (ControlsProfile::Myth2, LayoutPreset::RightHanded) => 0,
            (ControlsProfile::Myth2, LayoutPreset::LeftHanded) => 1,
            (ControlsProfile::Tfl, LayoutPreset::RightHanded) => 2,
            (ControlsProfile::Tfl, LayoutPreset::LeftHanded) => 3,
        };
        &CACHED_PRESETS[idx]
    }

    pub fn with_override(text: &str, source: &str) -> (Self, Vec<Diagnostic>) {
        let mut controls = Self::defaults();
        let diags = controls.apply_toml(text, source, true);
        let mut all = diags;
        all.extend(controls.duplicate_warnings(source));
        (controls, all)
    }

    pub fn tfl_with_override(text: &str, source: &str) -> (Self, Vec<Diagnostic>) {
        let mut controls = Self::preset(TFL_PRESETS[0]).unwrap_or_else(Self::defaults);
        let diags = controls.apply_toml_with(text, source, Some("tfl_"));
        let mut all = diags;
        all.extend(controls.duplicate_warnings(source));
        (controls, all)
    }

    fn apply_toml(&mut self, text: &str, source: &str, allow_preset: bool) -> Vec<Diagnostic> {
        self.apply_toml_with(text, source, allow_preset.then_some(""))
    }

    fn apply_toml_with(
        &mut self,
        text: &str,
        source: &str,
        presets: Option<&str>,
    ) -> Vec<Diagnostic> {
        let mut diags = Vec::new();
        let at = |offset: Option<std::ops::Range<usize>>| offset.map(|r| line_of(text, r.start));
        let mut report = |line: Option<usize>, message: String| {
            diags.push(Diagnostic {
                source: source.to_string(),
                line,
                message,
            })
        };
        let doc = match toml_edit::Document::parse(text.to_string()) {
            Ok(doc) => doc,
            Err(e) => {
                report(
                    at(e.span()),
                    format!("TOML syntax error: {}", e.message().trim()),
                );
                return diags;
            }
        };
        let root = doc.as_table();

        if let Some((key, item)) = root.get_key_value("preset") {
            let line = at(key.span());
            match (item.as_str(), presets) {
                (Some(name), Some(prefix)) => {
                    let full = if name.starts_with(prefix) {
                        name.to_string()
                    } else {
                        format!("{prefix}{name}")
                    };
                    let known = prefix.is_empty() != full.starts_with("tfl_");
                    match Self::preset(&full).filter(|_| known) {
                        Some(base) => *self = base,
                        None if prefix.is_empty() => report(
                            line,
                            format!("unknown preset {name:?} (expected one of {PRESETS:?})"),
                        ),
                        None => report(
                            line,
                            format!("unknown preset {name:?} (expected one of {TFL_PRESETS:?})"),
                        ),
                    }
                }
                (Some(_), None) => report(line, "`preset` is only allowed in a user file".into()),
                (None, _) => report(line, "`preset` must be a string".into()),
            }
        }

        for (name, _) in root.iter() {
            if matches!(name, "preset" | "bindings" | "options") {
                continue;
            }
            let line = root.get_key_value(name).and_then(|(k, _)| at(k.span()));
            report(
                line,
                format!("unknown top-level entry `{name}` (expected [bindings] or [options])"),
            );
        }

        if let Some(item) = root.get("bindings") {
            match item.as_table() {
                Some(table) => {
                    for (name, item) in table.iter() {
                        let line = table.get_key_value(name).and_then(|(k, _)| at(k.span()));
                        let Some(action) = ControlAction::from_config_name(name) else {
                            report(line, format!("unknown action `{name}`"));
                            continue;
                        };
                        let values: Vec<(Option<usize>, Option<&str>)> = match item.as_array() {
                            Some(array) => array
                                .iter()
                                .map(|v| (at(v.span()).or(line), v.as_str()))
                                .collect(),
                            None => vec![(at(item.span()).or(line), item.as_str())],
                        };
                        let mut bindings = Vec::new();
                        let mut ok = true;
                        for (vline, value) in values {
                            match value.map(Binding::parse) {
                                Some(Ok(b)) => {
                                    if !bindings.contains(&b) {
                                        bindings.push(b);
                                    }
                                }
                                Some(Err(e)) => {
                                    report(vline, format!("`{name}`: {e}; keeping the default"));
                                    ok = false;
                                }
                                None => {
                                    report(
                                        vline,
                                        format!(
                                            "`{name}`: bindings must be strings; keeping the default"
                                        ),
                                    );
                                    ok = false;
                                }
                            }
                        }
                        if ok {
                            self.bindings.insert(action, bindings);
                        }
                    }
                }
                None => report(at(item.span()), "`bindings` must be a table".into()),
            }
        }

        if let Some(item) = root.get("options") {
            match item.as_table() {
                Some(table) => {
                    for (name, item) in table.iter() {
                        let line = table.get_key_value(name).and_then(|(k, _)| at(k.span()));
                        if self.options.bool_mut(name).is_some() {
                            match item.as_bool() {
                                Some(v) => *self.options.bool_mut(name).expect("checked") = v,
                                None => report(
                                    line,
                                    format!(
                                        "option `{name}` must be true or false; keeping the default"
                                    ),
                                ),
                            }
                            continue;
                        }
                        let value = item.as_str().unwrap_or("");
                        match self.options.set_enum(name, value) {
                            Some(Ok(())) => {}
                            Some(Err(values)) => report(
                                line,
                                format!(
                                    "option `{name}`: bad value {:?} (expected one of {values:?}); keeping the default",
                                    item.as_str().map_or_else(
                                        || item.type_name().to_string(),
                                        str::to_string
                                    )
                                ),
                            ),
                            None => report(line, format!("unknown option `{name}`")),
                        }
                    }
                }
                None => report(at(item.span()), "`options` must be a table".into()),
            }
        }
        diags
    }

    pub fn duplicate_warnings(&self, source: &str) -> Vec<Diagnostic> {
        let mut by_binding: BTreeMap<Binding, Vec<ControlAction>> = BTreeMap::new();
        for (&action, bindings) in &self.bindings {
            for &b in bindings {
                by_binding.entry(b).or_default().push(action);
            }
        }
        by_binding
            .into_iter()
            .filter(|(_, actions)| actions.len() > 1)
            .map(|(b, actions)| Diagnostic {
                source: source.to_string(),
                line: None,
                message: format!(
                    "`{b}` is bound to several actions: {}",
                    actions
                        .iter()
                        .map(|a| a.config_name())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            })
            .collect()
    }

    pub fn bindings(&self, action: ControlAction) -> &[Binding] {
        self.bindings.get(&action).map_or(&[], Vec::as_slice)
    }

    pub fn bindings_map(&self) -> &BTreeMap<ControlAction, Vec<Binding>> {
        &self.bindings
    }

    pub fn is_held(&self, action: ControlAction, keys: &HeldKeys) -> bool {
        let mods = keys.modifiers();
        self.bindings(action)
            .iter()
            .any(|b| keys.is_down(b.key) && b.modifiers.satisfied_by(mods))
    }

    pub fn actions_for_press(&self, key: MythKey, keys: &HeldKeys) -> Vec<ControlAction> {
        self.actions_for_press_with(key, keys.modifiers())
    }

    pub fn actions_for_press_with(&self, key: MythKey, mods: Modifiers) -> Vec<ControlAction> {
        let mut best = 0;
        let mut found: Vec<(usize, ControlAction)> = Vec::new();
        for (&action, bindings) in &self.bindings {
            for b in bindings {
                if b.key == key && b.modifiers.satisfied_by(mods) {
                    let n = b.modifiers.count();
                    best = best.max(n);
                    found.push((n, action));
                }
            }
        }
        let mut out: Vec<ControlAction> = found
            .into_iter()
            .filter(|&(n, _)| n == best)
            .map(|(_, a)| a)
            .collect();
        out.dedup();
        out
    }

    pub fn toggles_fullscreen(&self, key: MythKey, mods: Modifiers) -> bool {
        self.actions_for_press_with(key, mods)
            .contains(&ControlAction::ToggleFullscreen)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeldKeys {
    down: BTreeSet<MythKey>,
}

impl HeldKeys {
    pub fn press(&mut self, key: MythKey) {
        self.down.insert(key);
    }

    pub fn release(&mut self, key: MythKey) {
        self.down.remove(&key);
    }

    pub fn clear(&mut self) {
        self.down.clear();
    }

    pub fn is_down(&self, key: MythKey) -> bool {
        self.down.contains(&key)
    }

    pub fn modifiers(&self) -> Modifiers {
        Modifiers {
            ctrl: self.is_down(MythKey::CONTROL),
            shift: self.is_down(MythKey::SHIFT),
            alt: self.is_down(MythKey::ALT_COMMAND) || self.is_down(MythKey::OPTION),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlsConfig {
    pub profile: ControlsProfile,
    pub preset: LayoutPreset,
    pub bindings: BTreeMap<ControlAction, Vec<Binding>>,
    pub options: ControlOptions,
}

impl ControlsConfig {
    pub fn defaults(profile: ControlsProfile) -> Self {
        Self::for_preset(profile, LayoutPreset::RightHanded)
    }

    pub fn for_preset(profile: ControlsProfile, preset: LayoutPreset) -> Self {
        let base = Controls::preset_cached(profile, preset);
        let mut bindings = BTreeMap::new();
        for &action in ControlAction::ALL {
            bindings.insert(action, base.bindings(action).to_vec());
        }
        Self {
            profile,
            preset,
            bindings,
            options: base.options,
        }
    }

    pub fn bindings(&self, action: ControlAction) -> &[Binding] {
        self.bindings.get(&action).map_or(&[], Vec::as_slice)
    }

    pub fn set_bindings(&mut self, action: ControlAction, keys: Vec<Binding>) {
        self.bindings.insert(action, keys);
    }

    pub fn unbind(&mut self, action: ControlAction) {
        self.bindings.insert(action, Vec::new());
    }

    pub fn reset_action(&mut self, action: ControlAction) {
        let default = action.preset_default_bindings(self.profile, self.preset);
        self.bindings.insert(action, default);
    }

    pub fn is_action_default(&self, action: ControlAction) -> bool {
        self.bindings(action)
            == action
                .preset_default_bindings(self.profile, self.preset)
                .as_slice()
    }

    pub fn apply_layout_preset(&mut self, preset: LayoutPreset) {
        self.preset = preset;
        let camera = match preset {
            LayoutPreset::RightHanded => &RIGHT_HANDED_CAMERA_BINDINGS,
            LayoutPreset::LeftHanded => &LEFT_HANDED_CAMERA_BINDINGS,
        };
        for &(action, key) in camera {
            let parsed = Binding::parse(key).expect("shipped preset camera key is valid");
            self.bindings.insert(action, vec![parsed]);
        }
    }

    pub fn reset_to_defaults(&mut self) {
        *self = Self::defaults(self.profile);
    }

    pub fn duplicate_bindings(&self) -> BTreeMap<Binding, Vec<ControlAction>> {
        let mut by_binding: BTreeMap<Binding, Vec<ControlAction>> = BTreeMap::new();
        for &action in ControlAction::ALL {
            for &binding in self.bindings(action) {
                by_binding.entry(binding).or_default().push(action);
            }
        }
        by_binding.retain(|_, actions| actions.len() > 1);
        by_binding
    }

    pub fn conflicts_for(&self, action: ControlAction) -> Vec<(Binding, Vec<ControlAction>)> {
        let duplicates = self.duplicate_bindings();
        let mut out = Vec::new();
        for &binding in self.bindings(action) {
            if let Some(actions) = duplicates.get(&binding) {
                let others: Vec<ControlAction> =
                    actions.iter().copied().filter(|&a| a != action).collect();
                if !others.is_empty() {
                    out.push((binding, others));
                }
            }
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlsSet {
    pub myth2: ControlsConfig,
    pub tfl: ControlsConfig,
}

impl Default for ControlsSet {
    fn default() -> Self {
        Self {
            myth2: ControlsConfig::defaults(ControlsProfile::Myth2),
            tfl: ControlsConfig::defaults(ControlsProfile::Tfl),
        }
    }
}

impl ControlsSet {
    pub fn profile(&self, profile: ControlsProfile) -> &ControlsConfig {
        match profile {
            ControlsProfile::Myth2 => &self.myth2,
            ControlsProfile::Tfl => &self.tfl,
        }
    }

    pub fn profile_mut(&mut self, profile: ControlsProfile) -> &mut ControlsConfig {
        match profile {
            ControlsProfile::Myth2 => &mut self.myth2,
            ControlsProfile::Tfl => &mut self.tfl,
        }
    }
}

fn parse_binding_item(item: &toml_edit::Item) -> Option<Vec<Binding>> {
    let values: Vec<Option<&str>> = match item.as_array() {
        Some(array) => array.iter().map(|v| v.as_str()).collect(),
        None => vec![item.as_str()],
    };
    let mut parsed = Vec::new();
    for value in values {
        let binding = Binding::parse(value?).ok()?;
        if !parsed.contains(&binding) {
            parsed.push(binding);
        }
    }
    Some(parsed)
}

pub fn read_controls_profile(
    text: &str,
    profile: ControlsProfile,
) -> Result<ControlsConfig, String> {
    let doc = toml_edit::Document::parse(text.to_owned()).map_err(|e| e.message().to_owned())?;
    let preset = table_at(&doc, profile.root_table())
        .and_then(|t| t.get("preset"))
        .and_then(|i| i.as_str())
        .and_then(|s| LayoutPreset::parse(s, profile))
        .unwrap_or(LayoutPreset::RightHanded);

    let mut config = ControlsConfig::for_preset(profile, preset);

    if let Some(table) = table_at(&doc, profile.bindings_table()) {
        for (name, item) in table.iter() {
            if let Some(action) = ControlAction::from_config_name(name)
                && let Some(parsed) = parse_binding_item(item)
            {
                config.bindings.insert(action, parsed);
            }
        }
    }

    if let Some(table) = table_at(&doc, profile.options_table()) {
        for (name, item) in table.iter() {
            if let Some(slot) = config.options.bool_mut(name) {
                if let Some(v) = item.as_bool() {
                    *slot = v;
                }
                continue;
            }
            if let Some(raw) = item.as_str() {
                let _ = config.options.set_enum(name, raw);
            }
        }
    }

    Ok(config)
}

pub fn read_controls_set(text: &str) -> Result<ControlsSet, String> {
    Ok(ControlsSet {
        myth2: read_controls_profile(text, ControlsProfile::Myth2)?,
        tfl: read_controls_profile(text, ControlsProfile::Tfl)?,
    })
}

fn binding_to_toml_value(bindings: &[Binding]) -> Value {
    match bindings {
        [single] => Value::Str(single.to_string()),
        many => Value::Strs(many.iter().map(ToString::to_string).collect()),
    }
}

pub fn write_controls_profile(text: &str, cfg: &ControlsConfig) -> Result<String, String> {
    let profile = cfg.profile;
    let doc = toml_edit::Document::parse(text.to_owned()).map_err(|e| e.message().to_owned())?;

    let existing_preset = table_at(&doc, profile.root_table())
        .and_then(|t| t.get("preset"))
        .and_then(|i| i.as_str())
        .map(str::to_owned);

    let mut out = text.to_owned();
    match cfg.preset {
        LayoutPreset::LeftHanded => {
            if existing_preset
                .as_deref()
                .and_then(|s| LayoutPreset::parse(s, profile))
                != Some(LayoutPreset::LeftHanded)
            {
                out = with_values(
                    &out,
                    profile.root_table(),
                    &[(
                        "preset",
                        Value::from(LayoutPreset::LeftHanded.config_name()),
                    )],
                )?;
            }
        }
        LayoutPreset::RightHanded => {
            if existing_preset.is_some() {
                out = remove_keys(&out, profile.root_table(), &["preset"])?;
            }
        }
    }

    let doc = toml_edit::Document::parse(out.clone()).map_err(|e| e.message().to_owned())?;
    let existing_bindings_table = table_at(&doc, profile.bindings_table());
    let base = ControlsConfig::for_preset(profile, cfg.preset);

    let mut binding_updates: Vec<(&'static str, Value)> = Vec::new();
    let mut binding_removals: Vec<&'static str> = Vec::new();

    for &action in ControlAction::ALL {
        let name = action.config_name();
        let desired = cfg.bindings(action);
        let default = base.bindings(action);
        let existing = existing_bindings_table
            .and_then(|t| t.get(name))
            .and_then(parse_binding_item);

        if existing.as_deref() == Some(desired) {
            continue;
        }
        if desired == default {
            if existing_bindings_table.is_some_and(|t| t.contains_key(name)) {
                binding_removals.push(name);
            }
        } else {
            binding_updates.push((name, binding_to_toml_value(desired)));
        }
    }

    if !binding_removals.is_empty() {
        out = remove_keys(&out, profile.bindings_table(), &binding_removals)?;
    }
    if !binding_updates.is_empty() {
        out = with_values(&out, profile.bindings_table(), &binding_updates)?;
    }

    let doc = toml_edit::Document::parse(out.clone()).map_err(|e| e.message().to_owned())?;
    let existing_options_table = table_at(&doc, profile.options_table());
    let default_opts = ControlOptions::defaults(profile).toml_entries();
    let desired_opts = cfg.options.toml_entries();

    let mut option_updates: Vec<(&'static str, Value)> = Vec::new();
    let mut option_removals: Vec<&'static str> = Vec::new();

    for ((name, desired), (_, default)) in desired_opts.into_iter().zip(default_opts) {
        let existing_matches = existing_options_table
            .and_then(|t| t.get(name))
            .is_some_and(|item| match &desired {
                Value::Bool(b) => item.as_bool() == Some(*b),
                Value::Str(s) => item.as_str().is_some_and(|v| v.eq_ignore_ascii_case(s)),
                _ => false,
            });
        if existing_matches {
            continue;
        }
        if desired == default {
            if existing_options_table.is_some_and(|t| t.contains_key(name)) {
                option_removals.push(name);
            }
        } else {
            option_updates.push((name, desired));
        }
    }

    if !option_removals.is_empty() {
        out = remove_keys(&out, profile.options_table(), &option_removals)?;
    }
    if !option_updates.is_empty() {
        out = with_values(&out, profile.options_table(), &option_updates)?;
    }

    Ok(out)
}

pub fn write_controls_set(text: &str, controls: &ControlsSet) -> Result<String, String> {
    let out = write_controls_profile(text, &controls.myth2)?;
    write_controls_profile(&out, &controls.tfl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toml_patch::table_text;

    #[test]
    fn controls_config_and_controls_presets_agree() {
        for profile in ControlsProfile::ALL {
            for preset in [LayoutPreset::RightHanded, LayoutPreset::LeftHanded] {
                let cfg = ControlsConfig::for_preset(profile, preset);
                let client = Controls::preset(profile.preset_name(preset)).expect("preset exists");
                assert_eq!(cfg.options, client.options);
                for &action in ControlAction::ALL {
                    assert_eq!(cfg.bindings(action), client.bindings(action), "{action:?}");
                }
            }
        }
    }

    #[test]
    fn controls_profile_round_trips_with_client_parser() {
        let initial = "\
# Player controls
[display]
sampling = \"software\"
";
        let mut set = ControlsSet::default();
        set.myth2.apply_layout_preset(LayoutPreset::LeftHanded);
        set.myth2.set_bindings(
            ControlAction::StopUnits,
            vec![
                Binding::parse("K").unwrap(),
                Binding::parse("Ctrl+Space").unwrap(),
            ],
        );
        set.myth2.options.reverse_axis = true;
        set.myth2.options.modern_mouse_controls = true;
        set.tfl.options.right_click = RightClick::GestureMove;
        set.tfl.options.modern_mouse_controls = true;
        set.tfl.unbind(ControlAction::GuardUnits);

        let written = write_controls_set(initial, &set).expect("write controls set");
        assert!(written.contains("# Player controls"));

        let reloaded = read_controls_set(&written).expect("read controls set");
        assert_eq!(reloaded, set);

        let m2_slice = table_text(&written, &["controls"]);
        let (m2_client, m2_diags) = Controls::with_override(&m2_slice, "test.toml");
        assert!(m2_diags.is_empty(), "{m2_diags:?}");
        assert_eq!(m2_client.options, set.myth2.options);
        for &action in ControlAction::ALL {
            assert_eq!(m2_client.bindings(action), set.myth2.bindings(action));
        }

        let tfl_slice = table_text(&written, &["tfl", "controls"]);
        let (tfl_client, tfl_diags) = Controls::tfl_with_override(&tfl_slice, "test.toml");
        assert!(tfl_diags.is_empty(), "{tfl_diags:?}");
        assert_eq!(tfl_client.options, set.tfl.options);
        for &action in ControlAction::ALL {
            assert_eq!(tfl_client.bindings(action), set.tfl.bindings(action));
        }
    }
}
