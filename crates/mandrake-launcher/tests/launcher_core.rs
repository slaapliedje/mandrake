use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use mandrake_conf::{
    AoPref, CutsceneFilterPref, EnhancedWaterPref, FirePref, FogPref, FpsCapPref, HdrPref,
    MenuArtPref, PreferencesPreset, PreferencesState, ReverbPref, SamplingPref, SpriteFilterPref,
    TflSelectionPref, TflSoundRulesPref, TflStatusBarPref, UiFilterPref, UiScalePref,
};
use mandrake_launcher::app::{LauncherApp, LauncherTab};
use mandrake_launcher::controls::{
    CapsLockOption, ControlAction, ControlsProfile, ControlsSet, HorizMouseMovementOption,
    KeyBinding, KeyModifiers, LayoutPreset, MouseWheelOption, MythKey, RightClickOption,
    binding_from_egui_key, egui_key_to_myth_key, format_binding_list, read_controls_set,
    write_controls_set,
};
use mandrake_launcher::folders::{FolderValidation, GlobalGameFolders};
use mandrake_launcher::launch::{resolve_mandrake_binary_from, run_mandrake_blocking};
use mandrake_launcher::launcher_state::{
    LAUNCHER_SCALE_DEFAULT_PCT, LAUNCHER_SCALE_MAX_PCT, LAUNCHER_SCALE_MIN_PCT,
    LAUNCHER_SCALE_PRESETS_PCT, LAUNCHER_SCALE_STEP_PCT, LauncherState, clamp_launcher_scale_pct,
    parse_launcher_scale_str, step_launcher_scale_pct,
};
use mandrake_launcher::per_map::{
    AppendBlockResult, MapEntry, PerMapBlockKind, PerMapGame, SHIPPED_DEFAULT_CONF_TOML,
    append_map_block, extract_per_map_toml, generate_map_block, has_map_block, merge_per_map_toml,
    shipped_per_map_defaults, validate_per_map_toml,
};
use mandrake_launcher::presets::{
    PresetId, PresetStore, ShippedPreset, parse_custom_preset_filename, validate_custom_name,
};
use mandrake_launcher::theme::{LauncherPalette, LauncherTheme};
use mandrake_launcher::toml_patch::{
    compute_configured_water_maps, extract_display_water_maps, parse_resolution_scale_str,
    read_preferences, read_resolution_scale, shipped_water_map_ids, write_preferences,
    write_resolution_scale,
};
use mandrake_launcher::user_dirs::{
    APP_DIR, DEFAULT_CONF_NAME, config_base_from, expand_game_folder, os_config_dir,
};
use mandrake_launcher::{initial_viewport_size, parse_cli};
use mandrake_tag::tfl::Game;

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-test-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn minimal_dng2_header() -> Vec<u8> {
    let mut bytes = vec![0u8; 128];
    bytes[0..2].copy_from_slice(&2u16.to_be_bytes());
    bytes[124..128].copy_from_slice(b"dng2");
    bytes
}

fn minimal_gor_archive() -> Vec<u8> {
    let mut out = vec![0u8; 0x80];
    out[0x00..0x02].copy_from_slice(&1u16.to_be_bytes());
    out[0x02..0x04].copy_from_slice(&1u16.to_be_bytes());
    out[0x28..0x2c].copy_from_slice(&0x80u32.to_be_bytes());
    out[0x2c..0x2e].copy_from_slice(&1u16.to_be_bytes());
    out[0x2e..0x30].copy_from_slice(&64u16.to_be_bytes());

    let mut tag_hdr = vec![0u8; 64];
    tag_hdr[0x20..0x24].copy_from_slice(b"mesh");
    tag_hdr[0x24..0x28].copy_from_slice(b"00tm");
    tag_hdr[0x30..0x34].copy_from_slice(&0x80u32.to_be_bytes());
    tag_hdr[0x34..0x38].copy_from_slice(&0u32.to_be_bytes());
    tag_hdr[0x3c..0x40].copy_from_slice(b"myth");
    out.extend_from_slice(&tag_hdr);
    out
}

#[test]
fn shipped_presets_match_session_preset_definitions() {
    let dir = temp_dir("shipped-presets");
    let store = PresetStore::discover(dir.clone());

    let orig = store
        .load(&PresetId::Shipped(ShippedPreset::Original))
        .expect("load original");
    assert_eq!(orig.preferences.preset(), PreferencesPreset::Original);
    assert!(!orig.preferences.tfl_smoothing);
    assert!(!orig.preferences.tfl_hover_frames);
    assert!(!orig.preferences.m3_ragdolls);

    let mr = store
        .load(&PresetId::Shipped(ShippedPreset::ModernRetro))
        .expect("load modern-retro");
    assert_eq!(mr.preferences.preset(), PreferencesPreset::ModernRetro);
    assert!(!mr.preferences.control_bar);
    assert_eq!(mr.preferences.tfl_status_bar, TflStatusBarPref::FitWidth);
    assert!(mr.preferences.m3_ragdolls);

    let tb = store
        .load(&PresetId::Shipped(ShippedPreset::TwiceBornHd))
        .expect("load twice-born-hd");
    assert_eq!(tb.preferences.preset(), PreferencesPreset::TwiceBornHd);
    assert!(tb.preferences.detail_textures);
    assert!(tb.preferences.hd_sprites);
    assert!(tb.preferences.m3_ragdolls);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preset_discovery_clone_rename_delete_and_materialize() {
    let dir = temp_dir("preset-lifecycle");
    std::fs::write(dir.join("mandrake.toml"), "[game]\n").unwrap();
    std::fs::write(dir.join("mandrake.alpha.toml"), "[display]\nvsync = true\n").unwrap();
    std::fs::write(dir.join("mandrake.Beta.toml"), "[display]\nvsync = false\n").unwrap();
    std::fs::write(dir.join("mandrake.bad.extra.toml"), "[display]\n").unwrap();
    std::fs::write(dir.join("launcher.toml"), "[launcher]\n").unwrap();

    let mut store = PresetStore::discover(dir.clone());
    assert_eq!(store.custom_names(), &["alpha", "Beta"]);

    let mut tweaked = store
        .load(&PresetId::Shipped(ShippedPreset::Original))
        .unwrap()
        .preferences;
    tweaked.vsync = true;
    tweaked.master_volume_pct = 85;

    let cloned = store
        .clone_preset(
            &PresetId::Shipped(ShippedPreset::Original),
            "my-retro",
            Some(&tweaked),
            None,
            None,
        )
        .expect("clone shipped preset");
    assert_eq!(cloned, PresetId::Custom("my-retro".to_owned()));
    assert!(dir.join("mandrake.my-retro.toml").is_file());

    let loaded_clone = store.load(&cloned).unwrap();
    assert!(loaded_clone.preferences.vsync);
    assert_eq!(loaded_clone.preferences.master_volume_pct, 85);

    assert!(
        store
            .clone_preset(&cloned, "my-retro", None, None, None)
            .is_err(),
        "duplicate custom preset name must fail"
    );

    let renamed = store
        .rename_preset("my-retro", "my-custom")
        .expect("rename custom preset");
    assert_eq!(renamed, PresetId::Custom("my-custom".to_owned()));
    assert!(!dir.join("mandrake.my-retro.toml").exists());
    assert!(dir.join("mandrake.my-custom.toml").is_file());

    let mat = store
        .materialize_for_launch(&PresetId::Shipped(ShippedPreset::TwiceBornHd))
        .expect("materialize shipped");
    assert!(mat.is_file());
    assert_eq!(
        mat.parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str()),
        Some("shipped")
    );
    store.refresh();
    assert!(
        !store.custom_names().contains(&"twicebornhd".to_owned()),
        "materialized shipped files must not appear in custom preset list"
    );

    store.delete_preset("my-custom").expect("delete preset");
    assert!(!dir.join("mandrake.my-custom.toml").exists());
    assert_eq!(store.custom_names(), &["alpha", "Beta"]);

    assert!(validate_custom_name("").is_err());
    assert!(validate_custom_name("../evil").is_err());
    assert!(validate_custom_name("a.b").is_err());
    assert_eq!(
        validate_custom_name("  good_name-1  "),
        Ok("good_name-1".to_owned())
    );
    assert_eq!(parse_custom_preset_filename("mandrake.toml"), None);
    assert_eq!(
        parse_custom_preset_filename("mandrake.night.toml"),
        Some("night".to_owned())
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn toml_edit_round_trip_preserves_comments_and_unrelated_tables() {
    let original = "\
# Top player comment
[display]
# Scale comment
ui_scale = 200 # keep inline comment
sampling = \"software\"

[controls]
preset = \"right_handed\"

[controls.bindings]
move_forward = \"W\" # forward key

[net]
name = \"Hero\"
port = 3453

[fog.map.cr01]
# Custom fog note
opacity = 0.42

[interface]
# Interface note
fullscreen = true
";

    let prefs = PreferencesState {
        fullscreen: false,
        ui_scale: UiScalePref::Pct150,
        resolution_scale_pct: 125,
        ui_filter: UiFilterPref::Sharp,
        sprite_filter: SpriteFilterPref::Lanczos2,
        sampling: SamplingPref::Bicubic,
        lighting: false,
        night_brightness: 30,
        fog: FogPref::Engine,
        enhanced_water: EnhancedWaterPref::AllMaps,
        fire: FirePref::Enhanced,
        ao: AoPref::High,
        detail_textures: true,
        hd_sprites: true,
        async_streaming: false,
        stream_budget_mb_tenths: 85,
        detail_shadows: false,
        vsync: true,
        fps_cap: FpsCapPref::Fps144,
        hdr: HdrPref::On,
        ten_bit: false,
        master_volume_pct: 125,
        sound_3d: false,
        hrtf: true,
        reverb: ReverbPref::On,
        tfl_sound_rules: TflSoundRulesPref::Tfl,
        status_bar_visible: true,
        control_bar: true,
        menu_art: MenuArtPref::Stock,
        cutscene_filter: CutsceneFilterPref::Linear,
        cutscene_hd: false,
        tfl_status_bar: TflStatusBarPref::Original,
        tfl_selection: TflSelectionPref::Tfl,
        tfl_smoothing: false,
        tfl_sprite_interpolation: false,
        tfl_hover_frames: false,
        m3_ragdolls: true,
    };

    let patched = write_preferences(original, &prefs).expect("write preferences");
    assert!(patched.contains("# Top player comment"));
    assert!(patched.contains("# Scale comment"));
    assert!(patched.contains("# keep inline comment"));
    assert!(patched.contains("[controls.bindings]"));
    assert!(patched.contains("move_forward = \"W\" # forward key"));
    assert!(patched.contains("name = \"Hero\""));
    assert!(patched.contains("port = 3453"));
    assert!(patched.contains("# Custom fog note"));
    assert!(patched.contains("opacity = 0.42"));
    assert!(patched.contains("# Interface note"));

    let reloaded = read_preferences(&patched).expect("read preferences back");
    assert_eq!(reloaded, prefs);
    assert!(patched.contains("async_streaming = false"));
    assert!(patched.contains("stream_budget_mb = 8.50"));
}

#[test]
fn per_map_extraction_validation_and_merge_back() {
    let full = "\
# Global comment
[display]
ui_scale = 200

[controls]
preset = \"right_handed\"

[fog]
[fog.map.cr01]
# Salvation fog
opacity = 0.3

[lighting.tfl.map.03di]
darkness = 0.85

[water.map.85tl]
color_mode = \"color\"

[net]
name = \"PlayerOne\"
";

    let extracted = extract_per_map_toml(full);
    assert!(extracted.contains("[fog.map.cr01]"));
    assert!(extracted.contains("[lighting.tfl.map.03di]"));
    assert!(extracted.contains("[water.map.85tl]"));
    assert!(!extracted.contains("[display]"));
    assert!(!extracted.contains("[controls]"));
    assert!(!extracted.contains("[net]"));
    assert!(validate_per_map_toml(&extracted).is_ok());

    let bad_syntax = "[fog.map.cr01]\nopacity = [0.3\n";
    let err = validate_per_map_toml(bad_syntax).expect_err("malformed TOML must fail");
    assert!(err.line.is_some());

    let forbidden_table = "[fog.map.cr01]\nopacity = 0.2\n\n[display]\nvsync = true\n";
    let err = validate_per_map_toml(forbidden_table).expect_err("non-per-map table must fail");
    assert!(err.message.contains("display"));
    assert_eq!(err.line, Some(4));

    let forbidden_root_key = "vsync = true\n";
    assert!(validate_per_map_toml(forbidden_root_key).is_err());

    let replacement = "\
[fog.map.12mp]
opacity = 0.55

[lighting.map.cr01]
darkness = 0.7
";
    let merged = merge_per_map_toml(full, replacement).expect("merge per-map");
    assert!(merged.contains("# Global comment"));
    assert!(merged.contains("ui_scale = 200"));
    assert!(merged.contains("preset = \"right_handed\""));
    assert!(merged.contains("name = \"PlayerOne\""));
    assert!(merged.contains("[fog.map.12mp]"));
    assert!(merged.contains("[lighting.map.cr01]"));
    assert!(!merged.contains("[fog.map.cr01]"));
    assert!(!merged.contains("[water.map.85tl]"));

    let shipped = shipped_per_map_defaults();
    assert!(shipped.contains("[fog.default]"));
    assert!(shipped.contains("[lighting.map.cr01]"));
    assert!(shipped.contains("[lighting.map.sg10]"));
    assert!(shipped.contains("[water.map.85tl]"));
    assert!(validate_per_map_toml(&shipped).is_ok());
}

#[test]
fn per_map_crlf_line_endings_round_trip() {
    let to_crlf = |s: &str| s.replace("\r\n", "\n").replace('\n', "\r\n");

    let shipped_crlf = to_crlf(SHIPPED_DEFAULT_CONF_TOML);
    let shipped_extracted = extract_per_map_toml(&shipped_crlf);
    assert!(!shipped_extracted.starts_with('\r'));
    assert!(!shipped_extracted.ends_with('\r'));
    assert!(shipped_extracted.contains("[fog.default]"));
    assert!(shipped_extracted.contains("[lighting.map.cr01]"));
    assert!(shipped_extracted.contains("[water.map.85tl]"));
    assert!(validate_per_map_toml(&shipped_extracted).is_ok());
    assert!(merge_per_map_toml(&shipped_crlf, &shipped_extracted).is_ok());

    let full_crlf = to_crlf(
        "\
# Global comment
[display]
ui_scale = 200

# Fog comment
[fog.map.cr01]
opacity = 0.3

[lighting.tfl.map.03di]
darkness = 0.85

[water.map.85tl]
color_mode = \"color\"

[net]
name = \"PlayerOne\"
",
    );

    let extracted = extract_per_map_toml(&full_crlf);
    assert!(!extracted.starts_with('\r'));
    assert!(!extracted.ends_with('\r'));
    assert!(extracted.contains("# Fog comment"));
    assert!(extracted.contains("[fog.map.cr01]"));
    assert!(extracted.contains("[lighting.tfl.map.03di]"));
    assert!(extracted.contains("[water.map.85tl]"));
    assert!(!extracted.contains("[display]"));
    assert!(!extracted.contains("[net]"));
    assert!(validate_per_map_toml(&extracted).is_ok());

    let replacement_crlf = to_crlf(
        "\
[fog.map.12mp]
opacity = 0.55

[lighting.map.cr01]
darkness = 0.7
",
    );
    assert!(validate_per_map_toml(&replacement_crlf).is_ok());

    let merged = merge_per_map_toml(&full_crlf, &replacement_crlf).expect("merge crlf per-map");
    assert!(merged.contains("# Global comment"));
    assert!(merged.contains("ui_scale = 200"));
    assert!(merged.contains("name = \"PlayerOne\""));
    assert!(merged.contains("[fog.map.12mp]"));
    assert!(merged.contains("[lighting.map.cr01]"));
    assert!(!merged.contains("[fog.map.cr01]"));
    assert!(!merged.contains("[water.map.85tl]"));

    let re_extracted = extract_per_map_toml(&merged);
    assert!(validate_per_map_toml(&re_extracted).is_ok());
}

#[test]
fn launcher_state_and_binary_resolution_and_user_dirs() {
    let dir = temp_dir("state-and-bin");

    let state = LauncherState {
        game: Game::Tfl,
        preset: PresetId::Custom("my-tfl".to_owned()),
        myth2_preset: None,
        tfl_preset: None,
        myth3_preset: None,
        extra_args: "--mesh 03di".to_owned(),
        theme: LauncherTheme::Light,
        ui_scale_pct: 125,
        report_url: None,
        check_updates_on_startup: true,
        dismissed_update_tag: None,
        ..LauncherState::default()
    };
    state.save(&dir).expect("save launcher.toml");
    let loaded = LauncherState::load(&dir);
    assert_eq!(loaded, state);

    let sibling_dir = dir.join("bin");
    std::fs::create_dir_all(&sibling_dir).unwrap();
    let bin_name = if cfg!(windows) {
        "mandrake.exe"
    } else {
        "mandrake"
    };
    let sibling_mandrake = sibling_dir.join(bin_name);
    std::fs::write(&sibling_mandrake, b"").unwrap();
    let fake_launcher = sibling_dir.join("mandrake-launcher");

    assert_eq!(
        resolve_mandrake_binary_from(
            Some(std::ffi::OsStr::new("/override/mandrake")),
            Some(&fake_launcher),
            None
        ),
        PathBuf::from("/override/mandrake")
    );
    assert_eq!(
        resolve_mandrake_binary_from(None, Some(&fake_launcher), None),
        sibling_mandrake
    );

    let env = |vars: &[(&str, &str)]| {
        let owned: Vec<(String, String)> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name: &str| {
            owned
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| OsString::from(v))
        }
    };
    assert_eq!(APP_DIR, "mandrake");
    assert_eq!(
        os_config_dir().and_then(|p| p.file_name().map(|n| n.to_os_string())),
        Some(OsString::from("mandrake"))
    );
    assert_eq!(
        config_base_from(
            env(&[("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/users/u")]),
            false
        )
        .map(|p| p.join(APP_DIR)),
        Some(PathBuf::from("/xdg/mandrake"))
    );
    assert_eq!(
        config_base_from(env(&[("HOME", "/users/u")]), false).map(|p| p.join(APP_DIR)),
        Some(PathBuf::from("/users/u/.config/mandrake"))
    );
    assert_eq!(
        config_base_from(env(&[("APPDATA", "C:\\Users\\u\\AppData\\Roaming")]), true)
            .map(|p| p.join(APP_DIR)),
        Some(PathBuf::from("C:\\Users\\u\\AppData\\Roaming").join("mandrake"))
    );
    assert_eq!(
        expand_game_folder(
            "~/Myth 2",
            Some(Path::new("/cfg")),
            Some(Path::new("/users/u"))
        ),
        PathBuf::from("/users/u/Myth 2")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_mandrake_captures_nonzero_exit_and_stderr_tail() {
    #[cfg(unix)]
    {
        let cmd = mandrake_launcher::launch::LaunchCommand {
            program: PathBuf::from("sh"),
            args: vec![
                std::ffi::OsString::from("-c"),
                std::ffi::OsString::from("echo 'fatal: missing tag archive' >&2; exit 42"),
            ],
        };
        let outcome = run_mandrake_blocking(&cmd);
        assert!(!outcome.success);
        assert_eq!(outcome.exit_code, Some(42));
        assert!(outcome.stderr_tail.contains("fatal: missing tag archive"));
        assert!(outcome.spawn_error.is_none());
    }

    let missing = mandrake_launcher::launch::LaunchCommand {
        program: PathBuf::from("/nonexistent-mandrake-binary-12345"),
        args: Vec::new(),
    };
    let outcome = run_mandrake_blocking(&missing);
    assert!(!outcome.success);
    assert!(outcome.spawn_error.is_some());
}

#[test]
fn controls_toml_round_trip_preserves_comments_multikeys_and_unrelated_tables() {
    let original = "\
# Player header comment
[display]
ui_scale = 200

[controls.bindings]
# Keep this comment on untouched key
move_forward = \"W\" # untouched inline comment
screenshot = [\"F13\", \"Alt+F12\"] # untouched multi-key

[net]
name = \"Hero\"

[fog.map.cr01]
opacity = 0.35
";

    let mut set = read_controls_set(original).expect("read initial controls");
    set.myth2.set_bindings(
        ControlAction::StopUnits,
        vec![KeyBinding::parse("Ctrl+Space").unwrap()],
    );
    set.myth2.unbind(ControlAction::Taunt);
    set.myth2.options.right_click = RightClickOption::DeselectUnits;
    set.myth2.options.mouse_wheel = MouseWheelOption::CyclePresets;
    set.myth2.options.caps_lock = CapsLockOption::HealthBars;
    set.myth2.options.horiz_mouse_movement = HorizMouseMovementOption::Orbit;
    set.myth2.options.enable_mouse_movement = false;
    set.myth2.options.top_corners_rotate_camera = true;
    set.myth2.options.bottom_corners_orbit_camera = true;
    set.myth2.options.reverse_axis = true;
    set.myth2.options.left_click_doesnt_gesture = true;
    set.myth2.options.tfl_mouse_actions = true;
    set.myth2.options.use_control_bar_inventory = true;
    set.myth2.options.alternate_preset_recall = true;
    set.myth2.options.right_click_through_ui = true;
    set.myth2.options.tilde_ignores_inventory = true;
    set.myth2.options.system_keyboard_layout = false;
    set.myth2.options.alternate_unit_selection = true;
    set.myth2.options.modern_mouse_controls = true;

    set.tfl.set_bindings(
        ControlAction::GuardUnits,
        vec![KeyBinding::parse("Alt+G").unwrap()],
    );
    set.tfl.unbind(ControlAction::OverheadMap);
    set.tfl.options.right_click = RightClickOption::GestureMove;
    set.tfl.options.reverse_axis = true;
    set.tfl.options.modern_mouse_controls = true;

    let patched = write_controls_set(original, &set).expect("write controls set");

    assert!(patched.contains("# Player header comment"));
    assert!(patched.contains("ui_scale = 200"));
    assert!(patched.contains("# Keep this comment on untouched key"));
    assert!(patched.contains("move_forward = \"W\" # untouched inline comment"));
    assert!(patched.contains("screenshot = [\"F13\", \"Alt+F12\"] # untouched multi-key"));
    assert!(patched.contains("taunt = []"));
    assert!(patched.contains("stop_units = \"Ctrl+Space\""));
    assert!(patched.contains("[tfl.controls.bindings]"));
    assert!(patched.contains("guard_units = \"Alt+G\""));
    assert!(patched.contains("overhead_map = []"));
    assert!(patched.contains("[tfl.controls.options]"));
    assert!(patched.contains("name = \"Hero\""));
    assert!(patched.contains("opacity = 0.35"));

    let reloaded = read_controls_set(&patched).expect("reload controls set");
    assert_eq!(reloaded, set);
    assert!(reloaded.myth2.bindings(ControlAction::Taunt).is_empty());
    assert!(reloaded.tfl.bindings(ControlAction::OverheadMap).is_empty());
    assert_eq!(
        format_binding_list(reloaded.myth2.bindings(ControlAction::Screenshot)),
        "F13, Alt+F12"
    );
}

#[test]
fn key_formatting_and_egui_mapping_match_mandrake_client_canonical_names() {
    let cases = [
        (egui::Key::W, None, egui::Modifiers::NONE, "W"),
        (
            egui::Key::Backtick,
            None,
            egui::Modifiers::NONE,
            "Backquote",
        ),
        (egui::Key::Enter, None, egui::Modifiers::NONE, "Return"),
        (egui::Key::Backspace, None, egui::Modifiers::NONE, "Delete"),
        (
            egui::Key::Delete,
            None,
            egui::Modifiers::NONE,
            "Forward Delete",
        ),
        (egui::Key::ArrowUp, None, egui::Modifiers::NONE, "Up Arrow"),
        (
            egui::Key::ArrowLeft,
            None,
            egui::Modifiers::NONE,
            "Left Arrow",
        ),
        (
            egui::Key::OpenBracket,
            None,
            egui::Modifiers::NONE,
            "Left Brace",
        ),
        (egui::Key::Comma, None, egui::Modifiers::NONE, "Less Than"),
        (
            egui::Key::Period,
            None,
            egui::Modifiers::NONE,
            "Greater Than",
        ),
        (
            egui::Key::Slash,
            None,
            egui::Modifiers::NONE,
            "Question Mark",
        ),
        (
            egui::Key::Plus,
            Some(egui::Key::Plus),
            egui::Modifiers::NONE,
            "Keypad Plus",
        ),
        (
            egui::Key::Equals,
            Some(egui::Key::Equals),
            egui::Modifiers::NONE,
            "Plus",
        ),
        (
            egui::Key::ControlLeft,
            None,
            egui::Modifiers::CTRL,
            "Control",
        ),
        (egui::Key::ShiftRight, None, egui::Modifiers::SHIFT, "Shift"),
        (
            egui::Key::AltLeft,
            None,
            egui::Modifiers::ALT,
            "Alt/Command",
        ),
        (
            egui::Key::SuperLeft,
            None,
            egui::Modifiers::MAC_CMD,
            "Alt/Command",
        ),
        (egui::Key::Q, None, egui::Modifiers::CTRL, "Ctrl+Q"),
        (egui::Key::F11, None, egui::Modifiers::ALT, "Alt+F11"),
        (egui::Key::F6, None, egui::Modifiers::SHIFT, "Shift+F6"),
        (
            egui::Key::Backspace,
            None,
            egui::Modifiers::SHIFT,
            "Shift+Delete",
        ),
    ];

    for (key, physical, mods, expected) in cases {
        let binding = binding_from_egui_key(key, physical, mods).expect("mapped key");
        assert_eq!(binding.to_string(), expected);
        assert_eq!(KeyBinding::parse(expected).unwrap(), binding);
    }

    assert_eq!(
        egui_key_to_myth_key(egui::Key::PageUp, None).map(MythKey::name),
        Some("Page Up")
    );
    assert_eq!(
        KeyBinding::parse("Ctrl+Shift+Alt+F12").unwrap(),
        KeyBinding {
            key: MythKey::from_name("F12").unwrap(),
            modifiers: KeyModifiers {
                ctrl: true,
                shift: true,
                alt: true,
            },
        }
    );
}

#[test]
fn duplicate_binding_detection_is_scoped_per_profile() {
    let mut set = ControlsSet::default();
    assert!(set.myth2.duplicate_bindings().is_empty());
    assert!(set.tfl.duplicate_bindings().is_empty());

    let w = KeyBinding::parse("W").unwrap();
    set.myth2.set_bindings(ControlAction::StopUnits, vec![w]);

    let dups = set.myth2.duplicate_bindings();
    assert_eq!(dups.len(), 1);
    assert_eq!(
        dups.get(&w),
        Some(&vec![ControlAction::MoveForward, ControlAction::StopUnits])
    );
    assert_eq!(
        set.myth2.conflicts_for(ControlAction::StopUnits),
        vec![(w, vec![ControlAction::MoveForward])]
    );
    assert!(
        set.tfl.duplicate_bindings().is_empty(),
        "Myth II duplicates must not leak into TFL profile"
    );

    set.myth2.unbind(ControlAction::StopUnits);
    assert!(set.myth2.duplicate_bindings().is_empty());
}

#[test]
fn tabs_profile_mapping_and_clone_with_controls_edits() {
    assert_eq!(LauncherTab::ALL.len(), 10);
    assert_eq!(LauncherTab::ALL[1], LauncherTab::Plugins);
    assert_eq!(LauncherTab::Plugins.label(), "Plugins");
    assert_eq!(LauncherTab::Plugins.capture_filename(), "02_plugins.png");
    assert_eq!(LauncherTab::ALL[5], LauncherTab::Controls);
    assert_eq!(LauncherTab::Controls.label(), "Controls");
    assert_eq!(LauncherTab::Controls.capture_filename(), "06_controls.png");
    assert_eq!(LauncherTab::ALL[7], LauncherTab::Bagrada);
    assert_eq!(LauncherTab::Bagrada.label(), "Bagrada");
    assert_eq!(LauncherTab::Bagrada.capture_filename(), "08_bagrada.png");
    assert_eq!(LauncherTab::ALL[8], LauncherTab::Server);
    assert_eq!(LauncherTab::Server.label(), "Server");
    assert_eq!(LauncherTab::Server.capture_filename(), "09_server.png");

    assert_eq!(
        ControlsProfile::for_game(Game::Myth2),
        ControlsProfile::Myth2
    );
    assert_eq!(
        ControlsProfile::for_game(Game::Myth3),
        ControlsProfile::Myth2
    );
    assert_eq!(ControlsProfile::for_game(Game::Tfl), ControlsProfile::Tfl);

    let dir = temp_dir("controls-clone");
    let mut store = PresetStore::discover(dir.clone());
    let mut loaded = store
        .load(&PresetId::Shipped(ShippedPreset::ModernRetro))
        .expect("load shipped");
    loaded
        .controls
        .myth2
        .apply_layout_preset(LayoutPreset::LeftHanded);
    loaded.controls.myth2.unbind(ControlAction::Taunt);
    loaded.controls.tfl.options.reverse_axis = true;

    let cloned = store
        .clone_preset(
            &PresetId::Shipped(ShippedPreset::ModernRetro),
            "lefty-custom",
            Some(&loaded.preferences),
            Some(&loaded.controls),
            None,
        )
        .expect("clone with controls");

    let reloaded = store.load(&cloned).expect("reload cloned preset");
    assert_eq!(reloaded.controls.myth2.preset, LayoutPreset::LeftHanded);
    assert!(
        reloaded
            .controls
            .myth2
            .bindings(ControlAction::Taunt)
            .is_empty()
    );
    assert!(reloaded.controls.tfl.options.reverse_axis);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn per_map_block_generation_shipped_vs_generic_and_duplicate_guard() {
    let bagrada = MapEntry {
        mesh_id: "balo".to_owned(),
        name: "07 Bagrada".to_owned(),
    };
    let tfl_fog = generate_map_block(PerMapGame::Tfl, PerMapBlockKind::Fog, &bagrada);
    assert!(tfl_fog.starts_with("# TFL: 07 Bagrada\n[fog.tfl.map.balo]\n"));
    assert!(tfl_fog.contains("opacity = 0.16"));
    assert!(tfl_fog.contains("color = [0.80, 0.85, 0.92]"));
    assert!(tfl_fog.contains("coverage = 0.35"));
    assert!(validate_per_map_toml(&tfl_fog).is_ok());

    let salvation = MapEntry {
        mesh_id: "cr01".to_owned(),
        name: "Salvation".to_owned(),
    };
    let m2_fog = generate_map_block(PerMapGame::Myth2, PerMapBlockKind::Fog, &salvation);
    assert!(m2_fog.starts_with("# Myth II: Salvation\n[fog.map.cr01]\n"));
    assert!(m2_fog.contains("opacity = 0.3"));
    assert!(validate_per_map_toml(&m2_fog).is_ok());

    let m2_light = generate_map_block(PerMapGame::Myth2, PerMapBlockKind::Lighting, &salvation);
    assert!(m2_light.starts_with("# Myth II: Salvation\n[lighting.map.cr01]\n"));
    assert!(m2_light.contains("darkness = 0.65"));
    assert!(validate_per_map_toml(&m2_light).is_ok());

    let madrigal = MapEntry {
        mesh_id: "03di".to_owned(),
        name: "The Siege of Madrigal".to_owned(),
    };
    let tfl_light = generate_map_block(PerMapGame::Tfl, PerMapBlockKind::Lighting, &madrigal);
    assert!(tfl_light.starts_with("# TFL: The Siege of Madrigal\n[lighting.tfl.map.03di]\n"));
    assert!(tfl_light.contains("darkness = 0.85"));
    assert!(validate_per_map_toml(&tfl_light).is_ok());

    let tarn = MapEntry {
        mesh_id: "85tl".to_owned(),
        name: "Last Stand at Tarn".to_owned(),
    };
    let shipped_water = generate_map_block(PerMapGame::Myth2, PerMapBlockKind::Water, &tarn);
    assert!(shipped_water.starts_with("# Myth II: Last Stand at Tarn\n[water.map.85tl]\n"));
    assert!(shipped_water.contains("color_mode = \"color\""));
    assert!(validate_per_map_toml(&shipped_water).is_ok());

    let custom_map = MapEntry {
        mesh_id: "xy99".to_owned(),
        name: "Custom Arena".to_owned(),
    };
    for kind in PerMapBlockKind::ALL {
        let block = generate_map_block(PerMapGame::Myth2, kind, &custom_map);
        assert!(block.starts_with("# Myth II: Custom Arena\n"));
        assert!(
            validate_per_map_toml(&block).is_ok(),
            "generated block must be valid TOML: {block}"
        );
    }
    let generic_fog = generate_map_block(PerMapGame::Myth2, PerMapBlockKind::Fog, &custom_map);
    assert!(generic_fog.contains("opacity = 0.5"));
    assert!(generic_fog.contains("patch_size = 6.0"));
    let generic_light =
        generate_map_block(PerMapGame::Myth2, PerMapBlockKind::Lighting, &custom_map);
    assert!(generic_light.contains("darkness = "));
    assert!(generic_light.contains("ambient_color = "));
    assert!(generic_light.contains("light_intensity = "));
    assert!(generic_light.contains("# sun_elevation = "));
    assert!(generic_light.contains("# sun_azimuth = "));
    assert!(generic_light.contains("# sun_color = "));
    assert!(generic_light.contains("# sun_intensity = "));
    assert!(generic_light.contains("# sun_shadow_strength = "));
    assert!(generic_light.contains("# sun_softness = "));
    assert!(validate_per_map_toml(&generic_light).is_ok());

    let generic_m2_water =
        generate_map_block(PerMapGame::Myth2, PerMapBlockKind::Water, &custom_map);
    assert!(generic_m2_water.starts_with("# Myth II: Custom Arena\n[water.map.xy99]\n"));
    assert!(validate_per_map_toml(&generic_m2_water).is_ok());

    let generic_water = generate_map_block(PerMapGame::Tfl, PerMapBlockKind::Water, &custom_map);
    assert!(generic_water.starts_with("# TFL: Custom Arena\n[water.tfl.map.xy99]\n"));
    assert!(generic_water.contains("color_mode = \"map\""));
    assert!(validate_per_map_toml(&generic_water).is_ok());

    let spaced = MapEntry {
        mesh_id: "2 ml".to_owned(),
        name: "Spaced Mesh".to_owned(),
    };
    let spaced_block = generate_map_block(PerMapGame::Tfl, PerMapBlockKind::Fog, &spaced);
    assert!(spaced_block.contains("[fog.tfl.map.\"2 ml\"]"));
    assert!(validate_per_map_toml(&spaced_block).is_ok());

    let first = match append_map_block("", PerMapGame::Tfl, PerMapBlockKind::Fog, &bagrada) {
        AppendBlockResult::Appended(s) => s,
        AppendBlockResult::Duplicate { .. } => panic!("empty text cannot be a duplicate"),
    };
    assert!(has_map_block(
        &first,
        PerMapGame::Tfl,
        PerMapBlockKind::Fog,
        "balo"
    ));
    let dup = append_map_block(&first, PerMapGame::Tfl, PerMapBlockKind::Fog, &bagrada);
    assert_eq!(
        dup,
        AppendBlockResult::Duplicate {
            header: "[fog.tfl.map.balo]".to_owned()
        }
    );

    let second = match append_map_block(
        &first,
        PerMapGame::Myth2,
        PerMapBlockKind::Lighting,
        &salvation,
    ) {
        AppendBlockResult::Appended(s) => s,
        AppendBlockResult::Duplicate { .. } => panic!("different table must append"),
    };
    assert!(validate_per_map_toml(&second).is_ok());
    assert!(second.contains("[fog.tfl.map.balo]"));
    assert!(second.contains("[lighting.map.cr01]"));

    let base_preset = "[display]\nui_scale = 200\n\n# Keep net comment\n[net]\nname = \"Hero\"\n";
    let merged = merge_per_map_toml(base_preset, &second).expect("merge generated blocks");
    assert!(merged.contains("# TFL: 07 Bagrada\n[fog.tfl.map.balo]"));
    assert!(merged.contains("# Myth II: Salvation\n[lighting.map.cr01]"));
    assert!(merged.contains("# Keep net comment\n[net]"));
    let re_extracted = extract_per_map_toml(&merged);
    assert!(re_extracted.contains("# TFL: 07 Bagrada\n[fog.tfl.map.balo]"));
    assert!(re_extracted.contains("# Myth II: Salvation\n[lighting.map.cr01]"));
    assert!(!re_extracted.contains("# Keep net comment"));
    let cleared = merge_per_map_toml(&merged, "").expect("clear per-map blocks");
    assert!(!cleared.contains("# TFL: 07 Bagrada"));
    assert!(cleared.contains("# Keep net comment\n[net]"));
}

#[test]
fn per_game_default_presets_persistence_backwards_compat_and_rename_delete() {
    let dir = temp_dir("per-game-defaults");

    let legacy_toml = "\
[launcher]
game = \"tfl\"
last_preset = \"custom:my-legacy\"
extra_args = \"--mesh 03di\"
";
    let legacy = LauncherState::parse(legacy_toml);
    assert_eq!(legacy.game, Game::Tfl);
    assert_eq!(legacy.preset, PresetId::Custom("my-legacy".to_owned()));
    assert_eq!(legacy.myth2_preset, None);
    assert_eq!(legacy.tfl_preset, None);
    assert_eq!(legacy.myth3_preset, None);
    assert_eq!(
        legacy.startup_preset(),
        PresetId::Custom("my-legacy".to_owned())
    );
    assert_eq!(
        legacy.default_preset_for(Game::Myth2),
        PresetId::Shipped(ShippedPreset::ModernRetro)
    );

    let bare_names_toml = "\
[launcher]
game = \"myth2\"
myth2_preset = \"Original\"
tfl_preset = \"Twice Born HD\"
myth3_preset = \"wolf-custom\"
";
    let bare = LauncherState::parse(bare_names_toml);
    assert_eq!(
        bare.default_preset_for(Game::Myth2),
        PresetId::Shipped(ShippedPreset::Original)
    );
    assert_eq!(
        bare.default_preset_for(Game::Tfl),
        PresetId::Shipped(ShippedPreset::TwiceBornHd)
    );
    assert_eq!(
        bare.default_preset_for(Game::Myth3),
        PresetId::Custom("wolf-custom".to_owned())
    );
    assert_eq!(
        bare.startup_preset(),
        PresetId::Shipped(ShippedPreset::Original)
    );

    let mut state = LauncherState::default();
    state.set_default_preset(Game::Myth2, PresetId::Custom("night-run".to_owned()));
    state.set_default_preset(Game::Tfl, PresetId::Shipped(ShippedPreset::Original));
    state.set_default_preset(Game::Myth3, PresetId::Custom("night-run".to_owned()));
    state.preset = PresetId::Custom("night-run".to_owned());
    state.save(&dir).expect("save per-game defaults");

    let mut reloaded = LauncherState::load(&dir);
    assert_eq!(reloaded, state);

    assert!(reloaded.on_preset_renamed("night-run", &PresetId::Custom("dawn-run".to_owned())));
    assert_eq!(reloaded.preset, PresetId::Custom("dawn-run".to_owned()));
    assert_eq!(
        reloaded.default_preset_for(Game::Myth2),
        PresetId::Custom("dawn-run".to_owned())
    );
    assert_eq!(
        reloaded.default_preset_for(Game::Tfl),
        PresetId::Shipped(ShippedPreset::Original)
    );
    assert_eq!(
        reloaded.default_preset_for(Game::Myth3),
        PresetId::Custom("dawn-run".to_owned())
    );

    assert!(reloaded.on_preset_deleted("dawn-run"));
    assert_eq!(
        reloaded.preset,
        PresetId::Shipped(ShippedPreset::ModernRetro)
    );
    assert_eq!(
        reloaded.default_preset_for(Game::Myth2),
        PresetId::Shipped(ShippedPreset::ModernRetro)
    );
    assert_eq!(
        reloaded.default_preset_for(Game::Tfl),
        PresetId::Shipped(ShippedPreset::Original)
    );
    assert_eq!(
        reloaded.default_preset_for(Game::Myth3),
        PresetId::Shipped(ShippedPreset::ModernRetro)
    );

    reloaded.save(&dir).expect("save after delete");
    assert_eq!(LauncherState::load(&dir), reloaded);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn configured_water_maps_derived_from_shipped_preset_and_per_map_edits() {
    assert_eq!(shipped_water_map_ids(), vec!["85tl", "85tn"]);

    let dir = temp_dir("configured-water");
    let mut store = PresetStore::discover(dir.clone());
    let cloned = store
        .clone_preset(
            &PresetId::Shipped(ShippedPreset::ModernRetro),
            "water-test",
            None,
            None,
            None,
        )
        .expect("clone modern-retro");

    let loaded = store.load(&cloned).expect("load cloned");
    assert_eq!(
        loaded.preferences.enhanced_water,
        EnhancedWaterPref::DemoMaps
    );

    let saved_prefs = store
        .save_custom_preferences("water-test", &loaded.preferences)
        .expect("save prefs");
    assert_eq!(
        extract_display_water_maps(&saved_prefs),
        vec!["85tc", "85tk", "85tl", "85tn"]
    );

    let per_map_with_cr01 = "\
# Myth II: Salvation
[water.map.cr01]
color_mode = \"map\"
turbidity = 1.2
";
    let after_add = store
        .save_custom_per_map("water-test", per_map_with_cr01)
        .expect("save per-map with cr01");
    assert_eq!(
        extract_display_water_maps(&after_add),
        vec!["85tc", "85tk", "85tl", "85tn", "cr01"]
    );

    let after_remove = store
        .save_custom_per_map("water-test", "")
        .expect("save empty per-map");
    assert_eq!(
        extract_display_water_maps(&after_remove),
        vec!["85tc", "85tk", "85tl", "85tn"]
    );

    let bare_preset = "[display]\nwater = \"enhanced\"\nwater_maps = [\"85tl\"]\n\n[water.map.00tm]\nturbidity = 0.8\n";
    assert_eq!(
        compute_configured_water_maps(bare_preset, None),
        vec!["00tm", "85tl", "85tn"]
    );

    let mut low_demo = loaded.preferences.clone();
    low_demo.enhanced_water = EnhancedWaterPref::LowDemoMaps;
    let saved_low_demo = store
        .save_custom_preferences("water-test", &low_demo)
        .expect("save low demo maps");
    assert!(saved_low_demo.contains("water = \"low\""));
    assert_eq!(
        extract_display_water_maps(&saved_low_demo),
        vec!["85tc", "85tk", "85tl", "85tn"]
    );
    let after_low_add = store
        .save_custom_per_map("water-test", per_map_with_cr01)
        .expect("save per-map under low demo");
    assert_eq!(
        extract_display_water_maps(&after_low_add),
        vec!["85tc", "85tk", "85tl", "85tn", "cr01"]
    );
    let after_low_remove = store
        .save_custom_per_map("water-test", "")
        .expect("remove per-map under low demo");
    assert_eq!(
        extract_display_water_maps(&after_low_remove),
        vec!["85tc", "85tk", "85tl", "85tn"]
    );

    let mut all_maps = loaded.preferences.clone();
    all_maps.enhanced_water = EnhancedWaterPref::AllMaps;
    let saved_all = store
        .save_custom_preferences("water-test", &all_maps)
        .expect("save all maps");
    assert!(extract_display_water_maps(&saved_all).is_empty());

    let mut low_all = loaded.preferences.clone();
    low_all.enhanced_water = EnhancedWaterPref::LowAllMaps;
    let saved_low_all = store
        .save_custom_preferences("water-test", &low_all)
        .expect("save low all maps");
    assert!(saved_low_all.contains("water = \"low\""));
    assert!(extract_display_water_maps(&saved_low_all).is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resolution_scale_parsing_and_toml_edit_round_trip() {
    assert_eq!(parse_resolution_scale_str("native"), Some(100));
    assert_eq!(parse_resolution_scale_str("Native"), Some(100));
    assert_eq!(parse_resolution_scale_str("50%"), Some(50));
    assert_eq!(parse_resolution_scale_str("150%"), Some(150));
    assert_eq!(parse_resolution_scale_str("200%"), Some(200));
    assert_eq!(parse_resolution_scale_str("75"), Some(75));
    assert_eq!(parse_resolution_scale_str("0.5"), Some(50));
    assert_eq!(parse_resolution_scale_str("1.5"), Some(150));
    assert_eq!(parse_resolution_scale_str("2.0"), Some(200));
    assert_eq!(parse_resolution_scale_str("24"), None);
    assert_eq!(parse_resolution_scale_str("201"), None);
    assert_eq!(parse_resolution_scale_str("0.1"), None);
    assert_eq!(parse_resolution_scale_str("2.5"), None);
    assert_eq!(parse_resolution_scale_str("250%"), None);
    assert_eq!(parse_resolution_scale_str("bogus"), None);

    let cases: &[(&str, u16)] = &[
        ("[display]\n", 100),
        ("[display]\nresolution_scale = 100\n", 100),
        ("[display]\nresolution_scale = 75\n", 75),
        ("[display]\nresolution_scale = 150\n", 150),
        ("[display]\nresolution_scale = 200\n", 200),
        ("[display]\nresolution_scale = \"50%\"\n", 50),
        ("[display]\nresolution_scale = \"200%\"\n", 200),
        ("[display]\nresolution_scale = 0.5\n", 50),
        ("[display]\nresolution_scale = 1.5\n", 150),
        ("[display]\nresolution_scale = 2.0\n", 200),
        ("[display]\nresolution_scale = \"native\"\n", 100),
        ("[display]\nresolution_scale = 10\n", 100),
        ("[display]\nresolution_scale = 250\n", 100),
        ("[display]\nresolution_scale = 2.5\n", 100),
        ("[display]\nresolution_scale = \"invalid\"\n", 100),
    ];
    for &(toml_text, expected) in cases {
        assert_eq!(
            read_resolution_scale(toml_text),
            expected,
            "case: {toml_text}"
        );
    }

    let original = "\
# Keep comment
[display]
ui_scale = 200
resolution_scale = 75 # inline note

[net]
name = \"Player\"
";
    let updated = write_resolution_scale(original, 150).expect("write 150");
    assert!(updated.contains("# Keep comment"));
    assert!(updated.contains("resolution_scale = 150 # inline note"));
    assert!(updated.contains("name = \"Player\""));
    assert_eq!(read_resolution_scale(&updated), 150);

    let clamped_hi = write_resolution_scale(&updated, 999).expect("clamp high");
    assert_eq!(read_resolution_scale(&clamped_hi), 200);
    let clamped_lo = write_resolution_scale(&updated, 5).expect("clamp low");
    assert_eq!(read_resolution_scale(&clamped_lo), 25);

    let mut prefs = read_preferences(original).expect("read prefs");
    assert_eq!(prefs.resolution_scale_pct, 75);
    prefs.resolution_scale_pct = 200;
    let round_trip = write_preferences(original, &prefs).expect("write with scale");
    assert!(round_trip.contains("resolution_scale = 200"));
    assert_eq!(read_resolution_scale(&round_trip), 200);
    assert_eq!(read_preferences(&round_trip).expect("reload"), prefs);

    let dir = temp_dir("res-scale-clone");
    let mut store = PresetStore::discover(dir.clone());
    prefs.resolution_scale_pct = 150;
    let cloned = store
        .clone_preset(
            &PresetId::Shipped(ShippedPreset::ModernRetro),
            "ssaa-preset",
            Some(&prefs),
            None,
            None,
        )
        .expect("clone with scale");
    let loaded = store.load(&cloned).expect("load cloned");
    assert_eq!(loaded.preferences.resolution_scale_pct, 150);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn launcher_upgrade_migrates_legacy_config_presets_and_game_folders() {
    let base = temp_dir("legacy-upgrade");
    let legacy = base.join(mandrake_launcher::user_dirs::LEGACY_APP_DIR);
    let current = base.join(APP_DIR);
    let m3_dir = base.join("Myth III");
    std::fs::create_dir_all(m3_dir.join("tags")).unwrap();
    std::fs::create_dir_all(legacy.join("m3-saves")).unwrap();
    std::fs::create_dir_all(legacy.join("m3-recordings")).unwrap();
    std::fs::write(legacy.join("m3-saves").join("Save 1"), b"save").unwrap();
    std::fs::write(legacy.join("m3-recordings").join("Film 1"), b"film").unwrap();
    std::fs::write(
        legacy.join(DEFAULT_CONF_NAME),
        format!(
            "[game]\nmyth3_data = \"{}\"\n",
            m3_dir.to_string_lossy().replace('\\', "\\\\")
        ),
    )
    .unwrap();
    std::fs::write(
        legacy.join("mandrake.my-setup.toml"),
        "[display]\nui_scale = 150\n",
    )
    .unwrap();

    let report = mandrake_common::legacy_config::migrate_legacy_config_in(&base);
    assert_eq!(report.errors, 0);
    assert_eq!(report.files_copied, 4);

    let folders = GlobalGameFolders::load(&current);
    assert_eq!(folders.configured_dir(Game::Myth3), Some(m3_dir.as_path()));
    let store = PresetStore::discover(current.clone());
    assert!(store.custom_names().iter().any(|n| n == "my-setup"));
    assert!(current.join("m3-saves").join("Save 1").is_file());
    assert!(current.join("m3-recordings").join("Film 1").is_file());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn global_game_folders_caches_validation_with_zero_per_frame_rescans() {
    let base = temp_dir("cached-validation");
    let cfg_dir = base.join("config");
    std::fs::create_dir_all(&cfg_dir).unwrap();

    let m2_dir = base.join("Myth II");
    std::fs::create_dir_all(m2_dir.join("tags")).unwrap();
    let m2_small = m2_dir.join("tags").join("small install");
    let dng2 = minimal_dng2_header();
    std::fs::write(&m2_small, &dng2).unwrap();
    std::fs::create_dir_all(m2_dir.join("plugins")).unwrap();
    for patch in mandrake_tag::tag_files::REQUIRED_PATCHES {
        std::fs::write(m2_dir.join("plugins").join(patch), &dng2).unwrap();
    }

    let tfl_dir = base.join("Myth_TFL");
    std::fs::create_dir_all(tfl_dir.join("tags")).unwrap();
    let tfl_gor = tfl_dir.join("tags").join("TAGS.GOR");
    std::fs::write(&tfl_gor, minimal_gor_archive()).unwrap();

    let m3_dir = base.join("Myth III");
    std::fs::create_dir_all(m3_dir.join("tags")).unwrap();
    let m3_small = m3_dir.join("tags").join("small.tag");
    std::fs::write(&m3_small, minimal_dng2_header()).unwrap();

    let mut folders = GlobalGameFolders::load(&cfg_dir);
    folders.set_dir(&cfg_dir, Game::Myth2, &m2_dir).unwrap();
    folders.set_dir(&cfg_dir, Game::Tfl, &tfl_dir).unwrap();
    folders.set_dir(&cfg_dir, Game::Myth3, &m3_dir).unwrap();

    assert!(folders.validation(Game::Myth2).is_valid());
    assert!(folders.validation(Game::Tfl).is_valid());
    assert!(folders.validation(Game::Myth3).is_valid());

    std::fs::remove_file(&m2_small).unwrap();
    std::fs::remove_file(&tfl_gor).unwrap();
    std::fs::remove_file(&m3_small).unwrap();

    for _ in 0..10 {
        assert!(folders.validation(Game::Myth2).is_valid());
        assert!(folders.validation(Game::Tfl).is_valid());
        assert!(folders.validation(Game::Myth3).is_valid());
    }

    folders.refresh_validation(Game::Tfl);
    assert!(matches!(
        folders.validation(Game::Tfl),
        FolderValidation::Invalid { .. }
    ));
    assert!(folders.validation(Game::Myth2).is_valid());
    assert!(folders.validation(Game::Myth3).is_valid());

    folders.refresh_auto_detect();
    assert!(matches!(
        folders.validation(Game::Myth2),
        FolderValidation::Invalid { .. }
    ));
    assert!(matches!(
        folders.validation(Game::Tfl),
        FolderValidation::Invalid { .. }
    ));
    assert!(matches!(
        folders.validation(Game::Myth3),
        FolderValidation::Invalid { .. }
    ));

    std::fs::write(&m3_small, minimal_dng2_header()).unwrap();
    folders.set_dir(&cfg_dir, Game::Myth3, &m3_dir).unwrap();
    assert!(folders.validation(Game::Myth3).is_valid());

    let cfg_entries: Vec<String> = std::fs::read_dir(&cfg_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        cfg_entries.iter().all(|name| !name.ends_with(".tmp")),
        "unexpected temp file in config dir: {cfg_entries:?}"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn launcher_state_theme_parse_save_round_trip_and_fallback() {
    let dir = temp_dir("theme-state");

    assert_eq!(LauncherState::default().theme, LauncherTheme::System);
    assert_eq!(LauncherState::parse("").theme, LauncherTheme::System);
    assert_eq!(
        LauncherState::parse("[launcher]\ntheme = \"unknown-value\"\n").theme,
        LauncherTheme::System
    );
    assert_eq!(
        LauncherState::parse("[launcher]\ntheme = \"LIGHT\"\n").theme,
        LauncherTheme::Light
    );
    assert_eq!(
        LauncherState::parse("[launcher]\ntheme = \"dark\"\n").theme,
        LauncherTheme::Dark
    );

    for theme in LauncherTheme::ALL {
        let state = LauncherState {
            theme,
            ..LauncherState::default()
        };
        state.save(&dir).expect("save launcher.toml");
        let loaded = LauncherState::load(&dir);
        assert_eq!(loaded.theme, theme);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn launcher_state_update_check_and_dismissed_tag_round_trip() {
    let dir = temp_dir("update-prefs-state");

    let defaults = LauncherState::default();
    assert!(defaults.check_updates_on_startup);
    assert_eq!(defaults.dismissed_update_tag, None);

    let legacy = LauncherState::parse(
        "[launcher]\ngame = \"soulblighter\"\npreset = \"shipped:modern-retro\"\n",
    );
    assert!(legacy.check_updates_on_startup);
    assert_eq!(legacy.dismissed_update_tag, None);

    let parsed = LauncherState::parse(
        "[launcher]\ncheck_updates_on_startup = false\ndismissed_update_tag = \"  v0.2.0  \"\n",
    );
    assert!(!parsed.check_updates_on_startup);
    assert_eq!(parsed.dismissed_update_tag.as_deref(), Some("v0.2.0"));

    let blank_tag = LauncherState::parse("[launcher]\ndismissed_update_tag = \"   \"\n");
    assert!(blank_tag.check_updates_on_startup);
    assert_eq!(blank_tag.dismissed_update_tag, None);

    let saved = LauncherState {
        check_updates_on_startup: false,
        dismissed_update_tag: Some("v0.2.0".to_owned()),
        ..LauncherState::default()
    };
    saved.save(&dir).expect("save update state");
    let loaded = LauncherState::load(&dir);
    assert_eq!(loaded, saved);

    let cleared = LauncherState {
        check_updates_on_startup: true,
        dismissed_update_tag: None,
        ..saved
    };
    cleared.save(&dir).expect("save cleared update state");
    let reloaded = LauncherState::load(&dir);
    assert_eq!(reloaded, cleared);
    let raw = std::fs::read_to_string(dir.join("launcher.toml")).expect("read launcher.toml");
    assert!(raw.contains("check_updates_on_startup = true"));
    assert!(!raw.contains("dismissed_update_tag"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parse_cli_supports_theme_override_and_rejects_invalid_values() {
    let default_cli = parse_cli(["mandrake-launcher".to_owned()]).expect("empty args");
    assert_eq!(default_cli.theme, None);

    for (arg, expected) in [
        ("system", LauncherTheme::System),
        ("light", LauncherTheme::Light),
        ("dark", LauncherTheme::Dark),
        ("Light", LauncherTheme::Light),
    ] {
        let cli = parse_cli([
            "mandrake-launcher".to_owned(),
            "--theme".to_owned(),
            arg.to_owned(),
        ])
        .expect("parse valid --theme");
        assert_eq!(cli.theme, Some(expected));
    }

    assert!(parse_cli(["mandrake-launcher".to_owned(), "--theme".to_owned()]).is_err());
    assert!(
        parse_cli([
            "mandrake-launcher".to_owned(),
            "--theme".to_owned(),
            "sepia".to_owned(),
        ])
        .is_err()
    );
}

#[test]
fn launcher_scale_parsing_stepping_clamping_and_state_round_trip() {
    assert_eq!(LAUNCHER_SCALE_MIN_PCT, 75);
    assert_eq!(LAUNCHER_SCALE_MAX_PCT, 200);
    assert_eq!(LAUNCHER_SCALE_DEFAULT_PCT, 100);
    assert_eq!(LAUNCHER_SCALE_STEP_PCT, 10);
    assert_eq!(LAUNCHER_SCALE_PRESETS_PCT, [75, 100, 125, 150, 175, 200]);

    assert_eq!(clamp_launcher_scale_pct(50), 75);
    assert_eq!(clamp_launcher_scale_pct(125), 125);
    assert_eq!(clamp_launcher_scale_pct(300), 200);

    assert_eq!(step_launcher_scale_pct(100, 10), 110);
    assert_eq!(step_launcher_scale_pct(100, -10), 90);
    assert_eq!(step_launcher_scale_pct(195, 10), 200);
    assert_eq!(step_launcher_scale_pct(80, -10), 75);
    assert_eq!(step_launcher_scale_pct(75, -10), 75);
    assert_eq!(step_launcher_scale_pct(200, 10), 200);

    for (raw, expected) in [
        ("75", Some(75)),
        ("100", Some(100)),
        ("150", Some(150)),
        ("200", Some(200)),
        (" 125 ", Some(125)),
        ("75%", Some(75)),
        ("125%", Some(125)),
        ("200%", Some(200)),
        (" 150 % ", Some(150)),
        ("0.75", Some(75)),
        ("1.0", Some(100)),
        ("1.25", Some(125)),
        ("1.5", Some(150)),
        ("2.0", Some(200)),
        ("74", None),
        ("201", None),
        ("74%", None),
        ("201%", None),
        ("0.74", None),
        ("2.01", None),
        ("-100", None),
        ("-1.0", None),
        ("NaN", None),
        ("inf", None),
        ("-inf", None),
        ("", None),
        ("%", None),
        ("bogus", None),
    ] {
        assert_eq!(parse_launcher_scale_str(raw), expected, "raw={raw:?}");
    }

    assert_eq!(LauncherState::default().ui_scale_pct, 100);
    assert_eq!(LauncherState::parse("").ui_scale_pct, 100);
    assert_eq!(
        LauncherState::parse("[launcher]\nui_scale = 150\n").ui_scale_pct,
        150
    );
    assert_eq!(
        LauncherState::parse("[launcher]\nui_scale = 1.25\n").ui_scale_pct,
        125
    );
    assert_eq!(
        LauncherState::parse("[launcher]\nui_scale = \"175%\"\n").ui_scale_pct,
        175
    );
    assert_eq!(
        LauncherState::parse("[launcher]\nui_scale = \"0.75\"\n").ui_scale_pct,
        75
    );
    for invalid in [
        "[launcher]\nui_scale = 50\n",
        "[launcher]\nui_scale = 250\n",
        "[launcher]\nui_scale = 0.5\n",
        "[launcher]\nui_scale = 2.5\n",
        "[launcher]\nui_scale = \"invalid\"\n",
        "[launcher]\nui_scale = true\n",
    ] {
        assert_eq!(
            LauncherState::parse(invalid).ui_scale_pct,
            100,
            "invalid={invalid:?}"
        );
    }

    let dir = temp_dir("scale-state");
    for pct in LAUNCHER_SCALE_PRESETS_PCT {
        let state = LauncherState {
            ui_scale_pct: pct,
            ..LauncherState::default()
        };
        state.save(&dir).expect("save launcher.toml");
        let raw = std::fs::read_to_string(dir.join("launcher.toml")).expect("read launcher.toml");
        assert!(raw.contains(&format!("ui_scale = {pct}")));
        assert_eq!(LauncherState::load(&dir).ui_scale_pct, pct);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parse_cli_supports_scale_override_and_viewport_sizing() {
    let default_cli = parse_cli(["mandrake-launcher".to_owned()]).expect("empty args");
    assert_eq!(default_cli.scale_pct, None);

    for (arg, expected) in [("75", 75), ("150%", 150), ("1.25", 125), ("2.0", 200)] {
        let cli = parse_cli([
            "mandrake-launcher".to_owned(),
            "--scale".to_owned(),
            arg.to_owned(),
        ])
        .expect("parse valid --scale");
        assert_eq!(cli.scale_pct, Some(expected));
    }

    let missing_err =
        parse_cli(["mandrake-launcher".to_owned(), "--scale".to_owned()]).expect_err("missing");
    assert!(missing_err.contains("75%"));

    let invalid_err = parse_cli([
        "mandrake-launcher".to_owned(),
        "--scale".to_owned(),
        "300%".to_owned(),
    ])
    .expect_err("out of range");
    assert!(invalid_err.contains("75%") && invalid_err.contains("200%"));

    let help = parse_cli(["mandrake-launcher".to_owned(), "--help".to_owned()]).expect_err("help");
    assert!(help.contains("[--scale PCT]"));

    assert_eq!(initial_viewport_size(75), [980.0, 720.0]);
    assert_eq!(initial_viewport_size(100), [980.0, 720.0]);
    assert_eq!(initial_viewport_size(125), [1225.0, 900.0]);
    assert_eq!(initial_viewport_size(150), [1440.0, 960.0]);
    assert_eq!(initial_viewport_size(200), [1440.0, 960.0]);
}

fn relative_luminance(c: egui::Color32) -> f64 {
    let channel = |v: u8| {
        let s = f64::from(v) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

fn contrast_ratio(a: egui::Color32, b: egui::Color32) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[test]
fn configure_style_populates_dark_and_light_themes_and_palettes_have_high_contrast() {
    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);

    let dark_style = ctx.style_of(egui::Theme::Dark);
    let light_style = ctx.style_of(egui::Theme::Light);

    assert!(dark_style.visuals.dark_mode);
    assert!(!light_style.visuals.dark_mode);
    assert_eq!(dark_style.spacing.item_spacing, egui::Vec2::new(8.0, 6.0));
    assert_eq!(light_style.spacing.item_spacing, egui::Vec2::new(8.0, 6.0));
    assert_eq!(dark_style.spacing.slider_width, 180.0);
    assert_eq!(light_style.spacing.slider_width, 180.0);

    assert!(relative_luminance(dark_style.visuals.panel_fill) < 0.05);
    assert!(relative_luminance(light_style.visuals.panel_fill) > 0.85);
    assert!(
        contrast_ratio(
            light_style.visuals.widgets.noninteractive.fg_stroke.color,
            light_style.visuals.window_fill
        ) >= 12.0
    );
    assert!(
        contrast_ratio(
            light_style.visuals.selection.stroke.color,
            light_style.visuals.selection.bg_fill
        ) >= 4.5
    );
    assert!(
        contrast_ratio(
            dark_style.visuals.selection.stroke.color,
            dark_style.visuals.selection.bg_fill
        ) >= 4.5
    );

    let dark_pal = LauncherPalette::for_dark_mode(true);
    let light_pal = LauncherPalette::for_dark_mode(false);

    assert!(relative_luminance(dark_pal.canvas_bg) < 0.05);
    assert!(relative_luminance(dark_pal.card_bg) < 0.05);
    assert!(relative_luminance(light_pal.canvas_bg) > 0.85);
    assert!(relative_luminance(light_pal.card_bg) > 0.95);
    assert!(relative_luminance(light_pal.body_text) < 0.05);
    assert!(relative_luminance(dark_pal.body_text) > 0.75);

    for (name, pal) in [("dark", dark_pal), ("light", light_pal)] {
        let pairs = [
            ("title_on_chrome", pal.title_text, pal.chrome_bg, 10.0),
            ("heading_on_card", pal.heading_text, pal.card_bg, 10.0),
            ("body_on_card", pal.body_text, pal.card_bg, 10.0),
            ("secondary_on_card", pal.secondary_text, pal.card_bg, 4.5),
            ("muted_on_card", pal.muted_text, pal.card_bg, 4.5),
            ("accent_on_card", pal.accent_text, pal.card_bg, 4.5),
            (
                "title_on_selected",
                pal.title_text,
                pal.card_selected_bg,
                10.0,
            ),
            ("badge", pal.selected_badge_text, pal.selected_badge_bg, 4.5),
            ("capture", pal.capture_text, pal.capture_bg, 4.5),
            ("status_ok", pal.status_ok_text, pal.card_bg, 4.5),
            ("status_warn", pal.status_warn_text, pal.card_bg, 4.5),
            ("status_error", pal.status_error_text, pal.card_bg, 4.5),
            ("info_banner", pal.info_banner_text, pal.info_banner_bg, 6.0),
            ("warn_banner", pal.warn_banner_text, pal.warn_banner_bg, 6.0),
            (
                "notice_error",
                pal.notice_error_text,
                pal.notice_error_bg,
                6.0,
            ),
            (
                "error_banner",
                pal.error_banner_text,
                pal.error_banner_bg,
                6.0,
            ),
            (
                "error_detail",
                pal.error_banner_detail_text,
                pal.error_banner_bg,
                6.0,
            ),
            (
                "play_enabled",
                pal.play_enabled_text,
                pal.play_enabled_bg,
                4.5,
            ),
            (
                "play_disabled",
                pal.play_disabled_text,
                pal.play_disabled_bg,
                4.5,
            ),
            ("danger_btn", pal.danger_btn_text, pal.danger_btn_bg, 4.5),
        ];
        for (pair_name, fg, bg, min_ratio) in pairs {
            let ratio = contrast_ratio(fg, bg);
            assert!(
                ratio >= min_ratio,
                "{name} palette `{pair_name}` contrast {ratio:.2} < {min_ratio:.1} (fg={fg:?}, bg={bg:?})"
            );
        }
    }
}
