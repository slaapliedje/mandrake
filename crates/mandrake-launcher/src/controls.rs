use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MAX_INPUT_PREFS_BYTES: u64 = 64 * 1024;

pub use mandrake_conf::controls::{
    ActionGroup, Binding as KeyBinding, CapsLock as CapsLockOption, ControlAction, ControlOptions,
    ControlsConfig, ControlsProfile, ControlsSet, HorizMouseMovement as HorizMouseMovementOption,
    KEY_NAMES, LEFT_HANDED_CAMERA_BINDINGS, LayoutPreset, Modifiers as KeyModifiers,
    MouseWheel as MouseWheelOption, MythKey, RIGHT_HANDED_CAMERA_BINDINGS,
    RightClick as RightClickOption, format_binding_list, read_controls_profile, read_controls_set,
    write_controls_profile, write_controls_set,
};
pub use mandrake_conf::myth2_input_prefs::{
    Myth2InputPrefs, Myth2InputSet, parse_myth2_input_prefs,
};

fn find_child_case_insensitive(dir: &Path, wanted: &str, want_dir: bool) -> Option<PathBuf> {
    let matches_kind = |path: &Path| (want_dir && path.is_dir()) || (!want_dir && path.is_file());
    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut fallback = None;
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().eq_ignore_ascii_case(wanted) {
                let path = entry.path();
                if matches_kind(&path) {
                    if name == wanted {
                        return Some(path);
                    }
                    if fallback.is_none() {
                        fallback = Some(path);
                    }
                }
            }
        }
        return fallback;
    }
    let direct = dir.join(wanted);
    matches_kind(&direct).then_some(direct)
}

pub fn find_myth2_preferences_dir(myth2_dir: Option<&Path>) -> Option<PathBuf> {
    let root = myth2_dir?;
    find_child_case_insensitive(root, "preferences", true)
}

pub fn find_myth2_input_prefs_path(myth2_dir: Option<&Path>) -> Option<PathBuf> {
    let prefs_dir = find_myth2_preferences_dir(myth2_dir)?;
    find_child_case_insensitive(&prefs_dir, "input", false)
}

pub fn load_myth2_input_prefs_file(path: &Path) -> Result<Myth2InputPrefs, String> {
    let file = File::open(path).map_err(|e| {
        if path.is_dir() {
            format!("{} is not a regular file", path.display())
        } else {
            format!("Failed to open {}: {e}", path.display())
        }
    })?;
    let meta = file
        .metadata()
        .map_err(|e| format!("Failed to inspect {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > MAX_INPUT_PREFS_BYTES {
        return Err(format!(
            "{} is too large ({} bytes; maximum is {} bytes)",
            path.display(),
            meta.len(),
            MAX_INPUT_PREFS_BYTES
        ));
    }
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_INPUT_PREFS_BYTES as usize));
    file.take(MAX_INPUT_PREFS_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX_INPUT_PREFS_BYTES {
        return Err(format!(
            "{} exceeds the {} byte limit",
            path.display(),
            MAX_INPUT_PREFS_BYTES
        ));
    }
    parse_myth2_input_prefs(&bytes).map_err(|e| format!("Failed to parse {}: {e}", path.display()))
}

pub fn egui_key_to_myth_key(key: egui::Key, physical_key: Option<egui::Key>) -> Option<MythKey> {
    if physical_key == Some(egui::Key::Plus) {
        return MythKey::from_name("Keypad Plus");
    }
    if physical_key == Some(egui::Key::Equals) {
        return MythKey::from_name("Plus");
    }
    let name = match key {
        egui::Key::Escape => "Escape",
        egui::Key::F1 => "F1",
        egui::Key::F2 => "F2",
        egui::Key::F3 => "F3",
        egui::Key::F4 => "F4",
        egui::Key::F5 => "F5",
        egui::Key::F6 => "F6",
        egui::Key::F7 => "F7",
        egui::Key::F8 => "F8",
        egui::Key::F9 => "F9",
        egui::Key::F10 => "F10",
        egui::Key::F11 => "F11",
        egui::Key::F12 => "F12",
        egui::Key::F13 => "F13",
        egui::Key::F14 => "F14",
        egui::Key::F15 => "F15",
        egui::Key::Backtick => "Backquote",
        egui::Key::Num1 => "1",
        egui::Key::Num2 => "2",
        egui::Key::Num3 => "3",
        egui::Key::Num4 => "4",
        egui::Key::Num5 => "5",
        egui::Key::Num6 => "6",
        egui::Key::Num7 => "7",
        egui::Key::Num8 => "8",
        egui::Key::Num9 => "9",
        egui::Key::Num0 => "0",
        egui::Key::Minus => "Minus",
        egui::Key::Equals | egui::Key::Plus => "Plus",
        egui::Key::Backspace => "Delete",
        egui::Key::Tab => "Tab",
        egui::Key::Q => "Q",
        egui::Key::W => "W",
        egui::Key::E => "E",
        egui::Key::R => "R",
        egui::Key::T => "T",
        egui::Key::Y => "Y",
        egui::Key::U => "U",
        egui::Key::I => "I",
        egui::Key::O => "O",
        egui::Key::P => "P",
        egui::Key::OpenBracket | egui::Key::OpenCurlyBracket => "Left Brace",
        egui::Key::CloseBracket | egui::Key::CloseCurlyBracket => "Right Brace",
        egui::Key::Backslash | egui::Key::Pipe => "Backslash",
        egui::Key::CapsLock => "Caps Lock",
        egui::Key::A => "A",
        egui::Key::S => "S",
        egui::Key::D => "D",
        egui::Key::F => "F",
        egui::Key::G => "G",
        egui::Key::H => "H",
        egui::Key::J => "J",
        egui::Key::K => "K",
        egui::Key::L => "L",
        egui::Key::Semicolon | egui::Key::Colon => "Semicolon",
        egui::Key::Quote => "Quote",
        egui::Key::Enter => "Return",
        egui::Key::ShiftLeft | egui::Key::ShiftRight => "Shift",
        egui::Key::Z => "Z",
        egui::Key::X => "X",
        egui::Key::C => "C",
        egui::Key::V => "V",
        egui::Key::B => "B",
        egui::Key::N => "N",
        egui::Key::M => "M",
        egui::Key::Comma => "Less Than",
        egui::Key::Period => "Greater Than",
        egui::Key::Slash | egui::Key::Questionmark => "Question Mark",
        egui::Key::ControlLeft | egui::Key::ControlRight => "Control",
        egui::Key::AltLeft | egui::Key::AltRight | egui::Key::SuperLeft | egui::Key::SuperRight => {
            "Alt/Command"
        }
        egui::Key::Space => "Space",
        egui::Key::ArrowUp => "Up Arrow",
        egui::Key::ArrowDown => "Down Arrow",
        egui::Key::ArrowLeft => "Left Arrow",
        egui::Key::ArrowRight => "Right Arrow",
        egui::Key::Insert | egui::Key::Help => "Help",
        egui::Key::Home => "Home",
        egui::Key::PageUp => "Page Up",
        egui::Key::Delete => "Forward Delete",
        egui::Key::End => "End",
        egui::Key::PageDown => "Page Down",
        egui::Key::NumLock | egui::Key::Clear => "Keypad Clear",
        _ => return None,
    };
    MythKey::from_name(name)
}

pub fn is_egui_modifier_key(key: egui::Key) -> bool {
    matches!(
        key,
        egui::Key::ShiftLeft
            | egui::Key::ShiftRight
            | egui::Key::ControlLeft
            | egui::Key::ControlRight
            | egui::Key::AltLeft
            | egui::Key::AltRight
            | egui::Key::SuperLeft
            | egui::Key::SuperRight
    )
}

pub fn binding_from_egui_key(
    key: egui::Key,
    physical_key: Option<egui::Key>,
    modifiers: egui::Modifiers,
) -> Option<KeyBinding> {
    let myth_key = egui_key_to_myth_key(key, physical_key)?;
    if myth_key.is_modifier() {
        return Some(KeyBinding {
            key: myth_key,
            modifiers: KeyModifiers::default(),
        });
    }
    Some(KeyBinding {
        key: myth_key,
        modifiers: KeyModifiers {
            ctrl: modifiers.ctrl,
            shift: modifiers.shift,
            alt: modifiers.alt || modifiers.mac_cmd,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mandrake-launcher-controls-{label}-{}-{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn load_myth2_input_prefs_file_rejects_oversized_file() {
        let dir = temp_dir("oversized");
        let path = dir.join("input");
        let oversized = vec![0u8; MAX_INPUT_PREFS_BYTES as usize + 1];
        std::fs::write(&path, &oversized).unwrap();

        let err = load_myth2_input_prefs_file(&path)
            .expect_err("oversized input prefs file must be rejected");
        assert!(
            err.contains("too large") || err.contains("limit"),
            "unexpected error: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_myth2_input_prefs_path_preserves_on_disk_casing() {
        let dir = temp_dir("casing");
        let prefs_dir = dir.join("Preferences");
        std::fs::create_dir_all(&prefs_dir).unwrap();
        let input_path = prefs_dir.join("Input");
        std::fs::write(&input_path, b"test").unwrap();

        let found = find_myth2_input_prefs_path(Some(&dir)).expect("find Preferences/Input");
        assert_eq!(found, input_path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_myth2_input_prefs_file_rejects_directory() {
        let dir = temp_dir("dir");
        let err = load_myth2_input_prefs_file(&dir)
            .expect_err("directory path must be rejected as non-regular file");
        assert!(
            err.contains("not a regular file"),
            "unexpected error: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
