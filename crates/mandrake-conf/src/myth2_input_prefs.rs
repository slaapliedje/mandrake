use std::collections::BTreeMap;

use crate::controls::{
    Binding, CapsLock, ControlAction, ControlOptions, ControlsConfig, HorizMouseMovement,
    KEY_NAMES, LEFT_HANDED_CAMERA_BINDINGS, LayoutPreset, Modifiers, MouseWheel, MythKey,
    RightClick,
};

const TAG_HEADER_LEN: usize = 0x40;
const PAYLOAD_LEN: usize = 0x0abc;
const PREF_GROUP: &[u8; 4] = b"pref";
const INPU_ID: &[u8; 4] = b"inpu";
const TAG_SIGNATURE: &[u8; 4] = b"mth2";
const EXPECTED_VERSION: u16 = 3;

const SET_COUNT: usize = 5;
const INPUT_DEF_OFFSET: usize = 0x08;
const INPUT_DEF_SIZE: usize = 0x210;
const MOUSE_CTRL_OFFSET: usize = 0xa58;
const MOUSE_CTRL_SIZE: usize = 0x14;
const CONTROL_ENTRIES_OFFSET: usize = 0x60;
const CONTROL_ENTRY_COUNT: usize = 54;
const CONTROL_ENTRY_SIZE: usize = 8;

const DEVICE_KEYBOARD: u16 = 1;
const ACTION_ID_PRESET_SELECTION: u16 = 25;
const INTERNAL_MODIFIER_FIRST: u16 = 0x28;
const INTERNAL_MODIFIER_LAST: u16 = 0x2b;

const INPUT_FLAG_RIGHT_CLICK_DESELECT: u32 = 0x0004;
const INPUT_FLAG_CONTROL_BAR_INVENTORY: u32 = 0x0008;
const INPUT_FLAG_ALT_PRESET_RECALL: u32 = 0x0020;
const INPUT_FLAG_RIGHT_CLICK_THROUGH_UI: u32 = 0x0040;
const INPUT_FLAG_TILDE_IGNORES_INVENTORY: u32 = 0x0080;
const INPUT_FLAG_ALT_UNIT_SELECTION: u32 = 0x0100;

const MOUSE_FLAG_ENABLE_MOVEMENT: u32 = 0x0001;
const MOUSE_FLAG_REVERSE_AXIS: u32 = 0x0002;
const MOUSE_FLAG_TOP_CORNERS_ROTATE: u32 = 0x0004;
const MOUSE_FLAG_BOTTOM_CORNERS_ORBIT: u32 = 0x0008;
const MOUSE_FLAG_TFL_ACTIONS: u32 = 0x0010;
const MOUSE_FLAG_RIGHT_CLICK_ATTACK: u32 = 0x0040;
const MOUSE_FLAG_WHEEL_MOVE: u32 = 0x0100;
const MOUSE_FLAG_WHEEL_ZOOM: u32 = 0x0200;
const MOUSE_FLAG_WHEEL_PRESETS: u32 = 0x0400;
const MOUSE_FLAG_LEFT_CLICK_NO_GESTURE: u32 = 0x0800;
const MOUSE_FLAG_WHEEL_INVENTORY: u32 = 0x1000;
const MOUSE_FLAG_RIGHT_CLICK_IGNORED: u32 = 0x2000;

const KEYBOARD_LAYOUT_NON_SYSTEM: u16 = 0x1000;

const CANONICAL_SET_NAMES: [&str; SET_COUNT] =
    ["Right Handed", "Left Handed", "User 1", "User 2", "User 3"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Myth2InputPrefs {
    pub active_set: usize,
    pub system_keyboard_layout: bool,
    pub sets: Vec<Myth2InputSet>,
}

impl Myth2InputPrefs {
    pub fn active(&self) -> &Myth2InputSet {
        &self.sets[self.active_set]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Myth2InputSet {
    pub index: usize,
    pub name: String,
    pub preset: LayoutPreset,
    pub bindings: BTreeMap<ControlAction, Vec<Binding>>,
    pub options: ControlOptions,
}

impl Myth2InputSet {
    pub fn apply_to(&self, target: &mut ControlsConfig) {
        target.preset = self.preset;
        target.options = self.options;
        for (&action, keys) in &self.bindings {
            if action.engine_id().is_some() {
                target.set_bindings(action, keys.clone());
            }
        }
    }
}

fn read_be_u16(buf: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([buf[offset], buf[offset + 1]])
}

fn read_be_i16(buf: &[u8], offset: usize) -> i16 {
    i16::from_be_bytes([buf[offset], buf[offset + 1]])
}

fn read_be_u32(buf: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn action_for_entry(action_id: u16, action_flags: u16) -> Option<ControlAction> {
    if (INTERNAL_MODIFIER_FIRST..=INTERNAL_MODIFIER_LAST).contains(&action_id) {
        return None;
    }
    if action_id == ACTION_ID_PRESET_SELECTION {
        let slot = (action_flags & 0x000f) as usize;
        return ControlAction::PRESET_SELECTIONS.get(slot).copied();
    }
    ControlAction::ALL
        .iter()
        .copied()
        .find(|a| a.engine_id() == Some(action_id))
}

fn detect_layout_preset(
    index: usize,
    bindings: &BTreeMap<ControlAction, Vec<Binding>>,
) -> LayoutPreset {
    if index == 1 {
        return LayoutPreset::LeftHanded;
    }
    let left_matches = LEFT_HANDED_CAMERA_BINDINGS
        .iter()
        .filter(|&&(action, key_name)| {
            let Some(expected) = Binding::parse(key_name).ok() else {
                return false;
            };
            bindings
                .get(&action)
                .is_some_and(|keys| keys.contains(&expected))
        })
        .count();
    if left_matches >= 8 {
        LayoutPreset::LeftHanded
    } else {
        LayoutPreset::RightHanded
    }
}

fn decode_caps_lock(raw: u8) -> CapsLock {
    match raw {
        0 => CapsLock::SelectionBoxes,
        1 => CapsLock::Ignored,
        2 => CapsLock::HealthBars,
        3 => CapsLock::PlayerStats,
        4 => CapsLock::ChatBacklog,
        _ => CapsLock::SelectionBoxes,
    }
}

fn decode_right_click(mouse_flags: u32, input_flags: u32) -> RightClick {
    if mouse_flags & MOUSE_FLAG_RIGHT_CLICK_ATTACK != 0 {
        RightClick::AttackGround
    } else if input_flags & INPUT_FLAG_RIGHT_CLICK_DESELECT != 0 {
        RightClick::DeselectUnits
    } else if mouse_flags & MOUSE_FLAG_RIGHT_CLICK_IGNORED != 0 {
        RightClick::Ignored
    } else {
        RightClick::GestureMove
    }
}

fn decode_mouse_wheel(mouse_flags: u32) -> MouseWheel {
    if mouse_flags & MOUSE_FLAG_WHEEL_MOVE != 0 {
        MouseWheel::Move
    } else if mouse_flags & MOUSE_FLAG_WHEEL_ZOOM != 0 {
        MouseWheel::Zoom
    } else if mouse_flags & MOUSE_FLAG_WHEEL_PRESETS != 0 {
        MouseWheel::CyclePresets
    } else if mouse_flags & MOUSE_FLAG_WHEEL_INVENTORY != 0 {
        MouseWheel::CycleInventory
    } else {
        MouseWheel::Ignored
    }
}

fn decode_horiz_mouse_axis(raw: u16) -> HorizMouseMovement {
    match raw {
        0x0006 => HorizMouseMovement::Move,
        0x0004 => HorizMouseMovement::Rotate,
        0x0000 => HorizMouseMovement::Orbit,
        _ => HorizMouseMovement::Ignored,
    }
}

pub fn parse_myth2_input_prefs(bytes: &[u8]) -> Result<Myth2InputPrefs, String> {
    if bytes.len() < TAG_HEADER_LEN {
        return Err(format!(
            "file is too short for a Myth II preferences header ({} bytes, need at least {TAG_HEADER_LEN})",
            bytes.len()
        ));
    }

    let group = &bytes[0x24..0x28];
    let id = &bytes[0x28..0x2c];
    if group != PREF_GROUP || id != INPU_ID {
        return Err(format!(
            "not a Myth II input preferences file (expected pref/inpu header, found {}/{})",
            String::from_utf8_lossy(group),
            String::from_utf8_lossy(id)
        ));
    }

    let sig = &bytes[0x3c..0x40];
    if sig != TAG_SIGNATURE {
        return Err(format!(
            "unexpected Myth II tag signature {:?} (expected \"mth2\")",
            String::from_utf8_lossy(sig)
        ));
    }

    let version = read_be_u16(bytes, 0x38);
    if version != EXPECTED_VERSION {
        return Err(format!(
            "unsupported Myth II input preferences version {version} (expected {EXPECTED_VERSION})"
        ));
    }

    let data_offset = read_be_u32(bytes, 0x2c) as usize;
    let payload_end = data_offset
        .checked_add(PAYLOAD_LEN)
        .filter(|&end| data_offset >= TAG_HEADER_LEN && end <= bytes.len())
        .ok_or_else(|| {
            format!(
                "truncated Myth II input preferences payload (offset {data_offset}, need {PAYLOAD_LEN} bytes, file is {} bytes)",
                bytes.len()
            )
        })?;

    let payload = &bytes[data_offset..payload_end];

    let active_set_raw = read_be_i16(payload, 0x00);
    let active_set = if (0..SET_COUNT as i16).contains(&active_set_raw) {
        active_set_raw as usize
    } else {
        0
    };

    let keyboard_layout_raw = read_be_u16(payload, 0x04);
    let system_keyboard_layout = keyboard_layout_raw != KEYBOARD_LAYOUT_NON_SYSTEM;

    let mut sets = Vec::with_capacity(SET_COUNT);
    for (i, canonical_name) in CANONICAL_SET_NAMES.iter().enumerate() {
        let set_base = INPUT_DEF_OFFSET + i * INPUT_DEF_SIZE;
        let mouse_base = MOUSE_CTRL_OFFSET + i * MOUSE_CTRL_SIZE;

        let raw_name = mandrake_common::mac_roman::decode_c(&payload[set_base..set_base + 0x40]);
        let trimmed_name = raw_name.trim();
        let name = if trimmed_name.is_empty() {
            (*canonical_name).to_owned()
        } else {
            trimmed_name.to_owned()
        };

        let input_flags = read_be_u32(payload, set_base + 0x40);
        let caps_lock = decode_caps_lock(payload[set_base + 0x5d]);
        let mouse_flags = read_be_u32(payload, mouse_base);
        let horiz_mouse_axis = read_be_u16(payload, mouse_base + 0x08);

        let options = ControlOptions {
            right_click: decode_right_click(mouse_flags, input_flags),
            mouse_wheel: decode_mouse_wheel(mouse_flags),
            caps_lock,
            horiz_mouse_movement: decode_horiz_mouse_axis(horiz_mouse_axis),
            enable_mouse_movement: mouse_flags & MOUSE_FLAG_ENABLE_MOVEMENT != 0,
            confine_cursor: ControlOptions::default().confine_cursor,
            top_corners_rotate_camera: mouse_flags & MOUSE_FLAG_TOP_CORNERS_ROTATE != 0,
            bottom_corners_orbit_camera: mouse_flags & MOUSE_FLAG_BOTTOM_CORNERS_ORBIT != 0,
            reverse_axis: mouse_flags & MOUSE_FLAG_REVERSE_AXIS != 0,
            left_click_doesnt_gesture: mouse_flags & MOUSE_FLAG_LEFT_CLICK_NO_GESTURE != 0,
            tfl_mouse_actions: mouse_flags & MOUSE_FLAG_TFL_ACTIONS != 0,
            use_control_bar_inventory: input_flags & INPUT_FLAG_CONTROL_BAR_INVENTORY != 0,
            alternate_preset_recall: input_flags & INPUT_FLAG_ALT_PRESET_RECALL != 0,
            right_click_through_ui: input_flags & INPUT_FLAG_RIGHT_CLICK_THROUGH_UI != 0,
            tilde_ignores_inventory: input_flags & INPUT_FLAG_TILDE_IGNORES_INVENTORY != 0,
            system_keyboard_layout,
            alternate_unit_selection: input_flags & INPUT_FLAG_ALT_UNIT_SELECTION != 0,
            modern_mouse_controls: false,
        };

        let mut bindings: BTreeMap<ControlAction, Vec<Binding>> = BTreeMap::new();
        for &action in ControlAction::ALL {
            if action.engine_id().is_some() {
                bindings.insert(action, Vec::new());
            }
        }

        for slot in 0..CONTROL_ENTRY_COUNT {
            let entry_base = set_base + CONTROL_ENTRIES_OFFSET + slot * CONTROL_ENTRY_SIZE;
            let device_type = read_be_u16(payload, entry_base);
            let key_code = read_be_u16(payload, entry_base + 2);
            let action_id = read_be_u16(payload, entry_base + 4);
            let action_flags = read_be_u16(payload, entry_base + 6);

            if device_type != DEVICE_KEYBOARD {
                continue;
            }
            let Some(action) = action_for_entry(action_id, action_flags) else {
                continue;
            };
            if (key_code as usize) >= KEY_NAMES.len() {
                continue;
            }
            let binding = Binding {
                key: MythKey(key_code as u8),
                modifiers: Modifiers::default(),
            };
            let list = bindings.entry(action).or_default();
            if !list.contains(&binding) {
                list.push(binding);
            }
        }

        let preset = detect_layout_preset(i, &bindings);
        sets.push(Myth2InputSet {
            index: i,
            name,
            preset,
            bindings,
            options,
        });
    }

    Ok(Myth2InputPrefs {
        active_set,
        system_keyboard_layout,
        sets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::{ControlsProfile, RIGHT_HANDED_CAMERA_BINDINGS};

    fn make_blank_prefs_bytes() -> Vec<u8> {
        let mut buf = vec![0u8; TAG_HEADER_LEN + PAYLOAD_LEN];
        buf[0x24..0x28].copy_from_slice(PREF_GROUP);
        buf[0x28..0x2c].copy_from_slice(INPU_ID);
        buf[0x2c..0x30].copy_from_slice(&(TAG_HEADER_LEN as u32).to_be_bytes());
        buf[0x38..0x3a].copy_from_slice(&EXPECTED_VERSION.to_be_bytes());
        buf[0x3c..0x40].copy_from_slice(TAG_SIGNATURE);
        for (i, canonical_name) in CANONICAL_SET_NAMES.iter().enumerate() {
            let set_base = TAG_HEADER_LEN + INPUT_DEF_OFFSET + i * INPUT_DEF_SIZE;
            let name = canonical_name.as_bytes();
            buf[set_base..set_base + name.len()].copy_from_slice(name);
            buf[set_base + 0x5e..set_base + 0x60].copy_from_slice(&(i as i16).to_be_bytes());
        }
        buf
    }

    fn write_entry(
        buf: &mut [u8],
        set_idx: usize,
        slot: usize,
        device_type: u16,
        key_code: u16,
        action_id: u16,
        action_flags: u16,
    ) {
        let off = TAG_HEADER_LEN
            + INPUT_DEF_OFFSET
            + set_idx * INPUT_DEF_SIZE
            + CONTROL_ENTRIES_OFFSET
            + slot * CONTROL_ENTRY_SIZE;
        buf[off..off + 2].copy_from_slice(&device_type.to_be_bytes());
        buf[off + 2..off + 4].copy_from_slice(&key_code.to_be_bytes());
        buf[off + 4..off + 6].copy_from_slice(&action_id.to_be_bytes());
        buf[off + 6..off + 8].copy_from_slice(&action_flags.to_be_bytes());
    }

    fn set_input_flags(buf: &mut [u8], set_idx: usize, flags: u32) {
        let off = TAG_HEADER_LEN + INPUT_DEF_OFFSET + set_idx * INPUT_DEF_SIZE + 0x40;
        buf[off..off + 4].copy_from_slice(&flags.to_be_bytes());
    }

    fn set_caps_lock(buf: &mut [u8], set_idx: usize, caps: u8) {
        let off = TAG_HEADER_LEN + INPUT_DEF_OFFSET + set_idx * INPUT_DEF_SIZE + 0x5d;
        buf[off] = caps;
    }

    fn set_mouse_controls(buf: &mut [u8], set_idx: usize, mouse_flags: u32, horiz_axis: u16) {
        let off = TAG_HEADER_LEN + MOUSE_CTRL_OFFSET + set_idx * MOUSE_CTRL_SIZE;
        buf[off..off + 4].copy_from_slice(&mouse_flags.to_be_bytes());
        buf[off + 8..off + 10].copy_from_slice(&horiz_axis.to_be_bytes());
    }

    #[test]
    fn parses_all_option_enums_and_priority_rules() {
        let mut buf = make_blank_prefs_bytes();
        set_input_flags(&mut buf, 0, INPUT_FLAG_RIGHT_CLICK_DESELECT);
        set_caps_lock(&mut buf, 0, 0);
        set_mouse_controls(
            &mut buf,
            0,
            MOUSE_FLAG_RIGHT_CLICK_ATTACK
                | MOUSE_FLAG_RIGHT_CLICK_IGNORED
                | MOUSE_FLAG_WHEEL_MOVE
                | MOUSE_FLAG_WHEEL_ZOOM
                | MOUSE_FLAG_WHEEL_PRESETS
                | MOUSE_FLAG_WHEEL_INVENTORY,
            0x0000,
        );

        set_input_flags(&mut buf, 1, INPUT_FLAG_RIGHT_CLICK_DESELECT);
        set_caps_lock(&mut buf, 1, 1);
        set_mouse_controls(
            &mut buf,
            1,
            MOUSE_FLAG_RIGHT_CLICK_IGNORED
                | MOUSE_FLAG_WHEEL_ZOOM
                | MOUSE_FLAG_WHEEL_PRESETS
                | MOUSE_FLAG_WHEEL_INVENTORY,
            0x0004,
        );

        set_caps_lock(&mut buf, 2, 2);
        set_mouse_controls(
            &mut buf,
            2,
            MOUSE_FLAG_RIGHT_CLICK_IGNORED | MOUSE_FLAG_WHEEL_PRESETS | MOUSE_FLAG_WHEEL_INVENTORY,
            0x0006,
        );

        set_caps_lock(&mut buf, 3, 3);
        set_mouse_controls(&mut buf, 3, MOUSE_FLAG_WHEEL_INVENTORY, 0x8000);

        set_caps_lock(&mut buf, 4, 4);
        set_mouse_controls(&mut buf, 4, 0, 0x1234);

        let parsed = parse_myth2_input_prefs(&buf).expect("parse valid prefs");
        assert_eq!(parsed.sets.len(), 5);

        assert_eq!(parsed.sets[0].options.right_click, RightClick::AttackGround);
        assert_eq!(parsed.sets[0].options.mouse_wheel, MouseWheel::Move);
        assert_eq!(
            parsed.sets[0].options.horiz_mouse_movement,
            HorizMouseMovement::Orbit
        );
        assert_eq!(parsed.sets[0].options.caps_lock, CapsLock::SelectionBoxes);

        assert_eq!(
            parsed.sets[1].options.right_click,
            RightClick::DeselectUnits
        );
        assert_eq!(parsed.sets[1].options.mouse_wheel, MouseWheel::Zoom);
        assert_eq!(
            parsed.sets[1].options.horiz_mouse_movement,
            HorizMouseMovement::Rotate
        );
        assert_eq!(parsed.sets[1].options.caps_lock, CapsLock::Ignored);

        assert_eq!(parsed.sets[2].options.right_click, RightClick::Ignored);
        assert_eq!(parsed.sets[2].options.mouse_wheel, MouseWheel::CyclePresets);
        assert_eq!(
            parsed.sets[2].options.horiz_mouse_movement,
            HorizMouseMovement::Move
        );
        assert_eq!(parsed.sets[2].options.caps_lock, CapsLock::HealthBars);

        assert_eq!(parsed.sets[3].options.right_click, RightClick::GestureMove);
        assert_eq!(
            parsed.sets[3].options.mouse_wheel,
            MouseWheel::CycleInventory
        );
        assert_eq!(
            parsed.sets[3].options.horiz_mouse_movement,
            HorizMouseMovement::Ignored
        );
        assert_eq!(parsed.sets[3].options.caps_lock, CapsLock::PlayerStats);

        assert_eq!(parsed.sets[4].options.right_click, RightClick::GestureMove);
        assert_eq!(parsed.sets[4].options.mouse_wheel, MouseWheel::Ignored);
        assert_eq!(
            parsed.sets[4].options.horiz_mouse_movement,
            HorizMouseMovement::Ignored
        );
        assert_eq!(parsed.sets[4].options.caps_lock, CapsLock::ChatBacklog);

        set_caps_lock(&mut buf, 4, 99);
        let parsed = parse_myth2_input_prefs(&buf).expect("parse invalid caps");
        assert_eq!(parsed.sets[4].options.caps_lock, CapsLock::SelectionBoxes);
    }

    #[test]
    fn parses_all_twelve_boolean_options_and_keyboard_layout_values() {
        let mut buf = make_blank_prefs_bytes();
        buf[TAG_HEADER_LEN + 0x04..TAG_HEADER_LEN + 0x06]
            .copy_from_slice(&KEYBOARD_LAYOUT_NON_SYSTEM.to_be_bytes());
        set_input_flags(
            &mut buf,
            2,
            INPUT_FLAG_CONTROL_BAR_INVENTORY
                | INPUT_FLAG_ALT_PRESET_RECALL
                | INPUT_FLAG_RIGHT_CLICK_THROUGH_UI
                | INPUT_FLAG_TILDE_IGNORES_INVENTORY
                | INPUT_FLAG_ALT_UNIT_SELECTION,
        );
        set_mouse_controls(
            &mut buf,
            2,
            MOUSE_FLAG_ENABLE_MOVEMENT
                | MOUSE_FLAG_REVERSE_AXIS
                | MOUSE_FLAG_TOP_CORNERS_ROTATE
                | MOUSE_FLAG_BOTTOM_CORNERS_ORBIT
                | MOUSE_FLAG_TFL_ACTIONS
                | MOUSE_FLAG_LEFT_CLICK_NO_GESTURE,
            0x0006,
        );

        let parsed = parse_myth2_input_prefs(&buf).expect("parse booleans");
        assert!(!parsed.system_keyboard_layout);
        let opts = parsed.sets[2].options;
        assert!(opts.enable_mouse_movement);
        assert!(opts.reverse_axis);
        assert!(opts.top_corners_rotate_camera);
        assert!(opts.bottom_corners_orbit_camera);
        assert!(opts.tfl_mouse_actions);
        assert!(opts.left_click_doesnt_gesture);
        assert!(opts.use_control_bar_inventory);
        assert!(opts.alternate_preset_recall);
        assert!(opts.right_click_through_ui);
        assert!(opts.tilde_ignores_inventory);
        assert!(opts.alternate_unit_selection);
        assert!(!opts.system_keyboard_layout);

        let zero = parsed.sets[0].options;
        assert!(!zero.enable_mouse_movement);
        assert!(!zero.reverse_axis);
        assert!(!zero.top_corners_rotate_camera);
        assert!(!zero.bottom_corners_orbit_camera);
        assert!(!zero.tfl_mouse_actions);
        assert!(!zero.left_click_doesnt_gesture);
        assert!(!zero.use_control_bar_inventory);
        assert!(!zero.alternate_preset_recall);
        assert!(!zero.right_click_through_ui);
        assert!(!zero.tilde_ignores_inventory);
        assert!(!zero.alternate_unit_selection);
        assert!(!zero.system_keyboard_layout);

        for raw_layout in [0x0000u16, 0x0042u16] {
            buf[TAG_HEADER_LEN + 0x04..TAG_HEADER_LEN + 0x06]
                .copy_from_slice(&raw_layout.to_be_bytes());
            let p = parse_myth2_input_prefs(&buf).expect("parse layout");
            assert!(p.system_keyboard_layout);
            assert!(p.sets[0].options.system_keyboard_layout);
        }
    }

    #[test]
    fn parses_all_44_engine_actions_ignores_mouse_and_modifiers_and_handles_unbound() {
        let mut buf = make_blank_prefs_bytes();
        buf[TAG_HEADER_LEN..TAG_HEADER_LEN + 2].copy_from_slice(&3i16.to_be_bytes());

        for slot in 0..4 {
            write_entry(&mut buf, 3, slot, 2, (slot + 2) as u16, 34 + slot as u16, 0);
        }
        for (i, aid) in (INTERNAL_MODIFIER_FIRST..=INTERNAL_MODIFIER_LAST).enumerate() {
            write_entry(&mut buf, 3, 4 + i, DEVICE_KEYBOARD, 70, aid, 0);
        }

        let engine_actions: Vec<ControlAction> = ControlAction::ALL
            .iter()
            .copied()
            .filter(|a| a.engine_id().is_some())
            .collect();
        assert_eq!(engine_actions.len(), 44);

        let mut expected_keys: BTreeMap<ControlAction, MythKey> = BTreeMap::new();
        for (idx, &action) in engine_actions.iter().enumerate() {
            let slot = 8 + idx;
            let action_id = action.engine_id().expect("engine action");
            let action_flags = match action.preset_index() {
                Some(p) => 0x0020 | (p as u16),
                None => 0x0080,
            };
            let key_code = if action == ControlAction::Taunt {
                0xFFFF
            } else {
                let code = (idx + 1) as u16;
                expected_keys.insert(action, MythKey(code as u8));
                code
            };
            write_entry(
                &mut buf,
                3,
                slot,
                DEVICE_KEYBOARD,
                key_code,
                action_id,
                action_flags,
            );
        }

        let parsed = parse_myth2_input_prefs(&buf).expect("parse 44 actions");
        assert_eq!(parsed.active_set, 3);
        let active = parsed.active();
        assert_eq!(active.name, "User 2");
        assert_eq!(active.bindings.len(), 44);

        for &action in &engine_actions {
            let actual = active.bindings.get(&action).expect("engine action present");
            if action == ControlAction::Taunt {
                assert!(actual.is_empty(), "0xFFFF sentinel must decode as unbound");
            } else {
                assert_eq!(
                    actual.as_slice(),
                    &[Binding {
                        key: expected_keys[&action],
                        modifiers: Modifiers::default(),
                    }],
                    "mismatch for {action:?}"
                );
            }
        }
    }

    #[test]
    fn detects_left_and_right_handed_presets_and_empty_name_fallback() {
        let mut buf = make_blank_prefs_bytes();
        let set2_name = TAG_HEADER_LEN + INPUT_DEF_OFFSET + 2 * INPUT_DEF_SIZE;
        buf[set2_name..set2_name + 0x40].fill(0);

        for (slot, &(action, key_name)) in LEFT_HANDED_CAMERA_BINDINGS.iter().take(8).enumerate() {
            let key = MythKey::from_name(key_name).expect("key");
            write_entry(
                &mut buf,
                2,
                slot,
                DEVICE_KEYBOARD,
                key.0 as u16,
                action.engine_id().unwrap(),
                0,
            );
        }

        for (slot, &(action, key_name)) in LEFT_HANDED_CAMERA_BINDINGS.iter().take(7).enumerate() {
            let key = MythKey::from_name(key_name).expect("key");
            write_entry(
                &mut buf,
                3,
                slot,
                DEVICE_KEYBOARD,
                key.0 as u16,
                action.engine_id().unwrap(),
                0,
            );
        }

        for (slot, &(action, key_name)) in RIGHT_HANDED_CAMERA_BINDINGS.iter().enumerate() {
            let key = MythKey::from_name(key_name).expect("key");
            write_entry(
                &mut buf,
                4,
                slot,
                DEVICE_KEYBOARD,
                key.0 as u16,
                action.engine_id().unwrap(),
                0,
            );
        }

        let parsed = parse_myth2_input_prefs(&buf).expect("parse presets");
        assert_eq!(parsed.sets[0].preset, LayoutPreset::RightHanded);
        assert_eq!(parsed.sets[1].preset, LayoutPreset::LeftHanded);
        assert_eq!(parsed.sets[2].name, "User 1");
        assert_eq!(parsed.sets[2].preset, LayoutPreset::LeftHanded);
        assert_eq!(parsed.sets[3].preset, LayoutPreset::RightHanded);
        assert_eq!(parsed.sets[4].preset, LayoutPreset::RightHanded);
    }

    #[test]
    fn active_set_out_of_range_falls_back_to_zero() {
        let mut buf = make_blank_prefs_bytes();
        for bad in [-1i16, 5i16, 120i16] {
            buf[TAG_HEADER_LEN..TAG_HEADER_LEN + 2].copy_from_slice(&bad.to_be_bytes());
            let parsed = parse_myth2_input_prefs(&buf).expect("parse out of range active_set");
            assert_eq!(parsed.active_set, 0);
        }
    }

    #[test]
    fn rejects_malformed_truncated_and_wrong_version_inputs() {
        assert!(parse_myth2_input_prefs(&[]).is_err());
        assert!(parse_myth2_input_prefs(&[0u8; 32]).is_err());

        let mut bad_group = make_blank_prefs_bytes();
        bad_group[0x24..0x28].copy_from_slice(b"mesh");
        assert!(parse_myth2_input_prefs(&bad_group).is_err());

        let mut bad_id = make_blank_prefs_bytes();
        bad_id[0x28..0x2c].copy_from_slice(b"soun");
        assert!(parse_myth2_input_prefs(&bad_id).is_err());

        let mut bad_sig = make_blank_prefs_bytes();
        bad_sig[0x3c..0x40].copy_from_slice(b"myth");
        assert!(parse_myth2_input_prefs(&bad_sig).is_err());

        let mut bad_ver = make_blank_prefs_bytes();
        bad_ver[0x38..0x3a].copy_from_slice(&2u16.to_be_bytes());
        let err = parse_myth2_input_prefs(&bad_ver).expect_err("wrong version");
        assert!(err.contains("version 2"));

        let mut truncated = make_blank_prefs_bytes();
        truncated.truncate(TAG_HEADER_LEN + PAYLOAD_LEN - 1);
        assert!(parse_myth2_input_prefs(&truncated).is_err());

        let mut bad_offset = make_blank_prefs_bytes();
        bad_offset[0x2c..0x30].copy_from_slice(&16u32.to_be_bytes());
        assert!(parse_myth2_input_prefs(&bad_offset).is_err());
    }

    #[test]
    fn apply_to_updates_engine_actions_and_options_while_preserving_client_only_bindings() {
        let mut buf = make_blank_prefs_bytes();
        set_input_flags(&mut buf, 2, INPUT_FLAG_RIGHT_CLICK_THROUGH_UI);
        set_caps_lock(&mut buf, 2, 2);
        set_mouse_controls(
            &mut buf,
            2,
            MOUSE_FLAG_ENABLE_MOVEMENT | MOUSE_FLAG_WHEEL_PRESETS | MOUSE_FLAG_RIGHT_CLICK_ATTACK,
            0x0004,
        );
        write_entry(
            &mut buf,
            2,
            0,
            DEVICE_KEYBOARD,
            MythKey::from_name("I").unwrap().0 as u16,
            ControlAction::MoveForward.engine_id().unwrap(),
            0,
        );
        write_entry(
            &mut buf,
            2,
            1,
            DEVICE_KEYBOARD,
            MythKey::from_name("K").unwrap().0 as u16,
            ControlAction::StopUnits.engine_id().unwrap(),
            0,
        );
        write_entry(
            &mut buf,
            2,
            2,
            DEVICE_KEYBOARD,
            MythKey::from_name("1").unwrap().0 as u16,
            ACTION_ID_PRESET_SELECTION,
            0x20,
        );
        write_entry(
            &mut buf,
            2,
            3,
            DEVICE_KEYBOARD,
            0xFFFF,
            ControlAction::Taunt.engine_id().unwrap(),
            0,
        );

        let parsed = parse_myth2_input_prefs(&buf).expect("parse");
        let set = &parsed.sets[2];

        let mut cfg = ControlsConfig::defaults(ControlsProfile::Myth2);
        let custom_quit = vec![Binding::parse("Ctrl+Shift+Q").unwrap()];
        let custom_shot = vec![Binding::parse("F12").unwrap()];
        let custom_speed = vec![Binding::parse("Page Up").unwrap()];
        let custom_fs = vec![Binding::parse("Alt+F11").unwrap()];
        cfg.set_bindings(ControlAction::Quit, custom_quit.clone());
        cfg.set_bindings(ControlAction::Screenshot, custom_shot.clone());
        cfg.set_bindings(ControlAction::GameSpeedUp, custom_speed.clone());
        cfg.set_bindings(ControlAction::ToggleFullscreen, custom_fs.clone());

        let client_only_before: Vec<(ControlAction, Vec<Binding>)> = ControlAction::ALL
            .iter()
            .copied()
            .filter(|a| a.engine_id().is_none())
            .map(|a| (a, cfg.bindings(a).to_vec()))
            .collect();

        set.apply_to(&mut cfg);

        assert_eq!(
            cfg.bindings(ControlAction::MoveForward),
            &[Binding::parse("I").unwrap()]
        );
        assert_eq!(
            cfg.bindings(ControlAction::StopUnits),
            &[Binding::parse("K").unwrap()]
        );
        assert_eq!(
            cfg.bindings(ControlAction::PresetSelection1),
            &[Binding::parse("1").unwrap()]
        );
        assert!(cfg.bindings(ControlAction::Taunt).is_empty());

        assert_eq!(cfg.options.right_click, RightClick::AttackGround);
        assert_eq!(cfg.options.mouse_wheel, MouseWheel::CyclePresets);
        assert_eq!(cfg.options.caps_lock, CapsLock::HealthBars);
        assert_eq!(cfg.options.horiz_mouse_movement, HorizMouseMovement::Rotate);
        assert!(cfg.options.enable_mouse_movement);
        assert!(cfg.options.right_click_through_ui);

        for (action, before) in client_only_before {
            assert_eq!(
                cfg.bindings(action),
                before.as_slice(),
                "client-only action {action:?} must be preserved"
            );
        }
    }
}
