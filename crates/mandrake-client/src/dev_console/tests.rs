use std::path::PathBuf;

use mandrake_tag::tfl::Game;
use winit::keyboard::KeyCode;

use super::cvar::{AO_CHOICES, CvarTomlKey};
use super::render::{ConsoleLayout, format_footer_status, to_ascii_bytes};
use super::*;
use crate::controls::Modifiers;

#[derive(Default)]
struct MockHost {
    applied: Vec<(String, CvarValue)>,
    fail_on: Option<String>,
    note_on: Option<(String, String)>,
    save_path: Option<PathBuf>,
    dumped: Vec<String>,
    sync: Option<SyncHealth>,
    plugins: Vec<PluginInfo>,
    stream: ConsoleStreamStats,
    reload_result: Option<Result<String, String>>,
    registry_cfg: mandrake_conf::plugin_settings::PluginsSettings,
}

impl DevConsoleHost for MockHost {
    fn apply_cvar(&mut self, name: &str, value: &CvarValue) -> Result<Option<String>, String> {
        if self.fail_on.as_deref() == Some(name) {
            return Err("rejected by host".to_owned());
        }
        self.applied.push((name.to_owned(), value.clone()));
        if let Some((target, note)) = &self.note_on
            && target == name
        {
            return Ok(Some(note.clone()));
        }
        Ok(None)
    }

    fn stats(&self) -> ConsoleStats {
        ConsoleStats {
            game: "Myth II",
            map_id: "cr01".to_owned(),
            map_name: "Willow Creek".to_owned(),
            tick: 420,
            game_speed: "1.00x".to_owned(),
            fps: 240.0,
            frame_ms: 3.12,
            resolution: (1920, 1080),
            scene_resolution: (1920, 1080),
            frame_budget_enabled: false,
            frame_budget_detail: None,
        }
    }

    fn stream_stats(&self) -> ConsoleStreamStats {
        self.stream
    }

    fn plugins(&self) -> Vec<PluginInfo> {
        self.plugins.clone()
    }

    fn sync_status(&self) -> SyncHealth {
        self.sync.unwrap_or(SyncHealth::Ok { tick: 420 })
    }

    fn preset_dump_data(&self) -> PresetDumpData {
        PresetDumpData {
            game: Game::Myth2,
            mesh_id: "cr01".to_owned(),
            lighting: Some(crate::lighting::MapLighting {
                enabled: true,
                ambient_tint: [0.3, 0.35, 0.5],
                base_ambient_tint: [0.3, 0.35, 0.5],
                night_brightness: 0,
                light_intensity: 1.25,
                point_shadows: true,
                sun: Some(crate::lighting::DirectionalSun {
                    elevation: 30.0,
                    azimuth: -120.0,
                    color: [1.0, 0.85, 0.65],
                    intensity: 0.75,
                    shadow_strength: 0.5,
                    softness: mandrake_render::DEFAULT_SUN_SOFTNESS,
                }),
            }),
            fog: Some(crate::fog_config::FogSettings {
                opacity: 0.5,
                falloff: 0.25,
                base: 0.5,
                patchiness: 0.7,
                patch_size: 6.0,
                speed: 0.35,
                coverage: 0.5,
                softness: 0.5,
                color: Some([0.4, 0.45, 0.5]),
            }),
            fog_enabled: true,
            water_enhanced: true,
            water: Some(mandrake_view::water::WaterSettings::default()),
        }
    }

    fn save_path(&self) -> Option<PathBuf> {
        self.save_path.clone()
    }

    fn on_preset_dumped(&mut self, snippet: &str) {
        self.dumped.push(snippet.to_owned());
    }

    fn reload_plugins(&mut self) -> Result<String, String> {
        self.reload_result
            .clone()
            .unwrap_or_else(|| Err("plugins.reload is disabled while a map is active".to_owned()))
    }

    fn plugin_registry_command(&mut self, args: &[String]) -> Result<String, String> {
        match crate::plugin_fetch::apply_plugins_registry_args(
            &mut self.registry_cfg,
            self.save_path.as_deref(),
            args,
            true,
        )? {
            crate::plugin_fetch::RegistryCommandOutcome::Status(msg)
            | crate::plugin_fetch::RegistryCommandOutcome::Updated(msg) => Ok(msg),
            crate::plugin_fetch::RegistryCommandOutcome::RefreshRequested => {
                Ok("refreshing plugin registry".to_owned())
            }
        }
    }

    fn plugin_peer_uploads_command(&mut self, args: &[String]) -> Result<String, String> {
        crate::plugin_fetch::apply_plugins_peer_uploads_args(
            &mut self.registry_cfg,
            self.save_path.as_deref(),
            args,
        )
        .map(|(_, msg)| msg)
    }
}

fn key_press(code: KeyCode, mods: Modifiers, text: Option<&str>) -> DevConsoleKeyEvent<'_> {
    DevConsoleKeyEvent {
        code: Some(code),
        pressed: true,
        repeat: false,
        modifiers: mods,
        text,
    }
}

const NO_MODS: Modifiers = Modifiers {
    ctrl: false,
    shift: false,
    alt: false,
};

const SHIFT_MOD: Modifiers = Modifiers {
    ctrl: false,
    shift: true,
    alt: false,
};

const CTRL_MOD: Modifiers = Modifiers {
    ctrl: true,
    shift: false,
    alt: false,
};

#[test]
fn hotkey_toggle_never_swallows_plain_backquote() {
    let mut console = DevConsole::new();
    assert!(!console.is_open());

    // Plain Backquote is Myth II's clear_selection key and must pass through.
    assert_eq!(
        console.handle_key(key_press(KeyCode::Backquote, NO_MODS, Some("`"))),
        DevConsoleAction::Ignored
    );
    assert!(!console.is_open());

    // Ctrl+Alt+Backquote is freecam and must pass through.
    let ctrl_alt = Modifiers {
        ctrl: true,
        shift: false,
        alt: true,
    };
    assert_eq!(
        console.handle_key(key_press(KeyCode::Backquote, ctrl_alt, None)),
        DevConsoleAction::Ignored
    );
    assert!(!console.is_open());

    // F8 opens and closes cleanly.
    assert_eq!(
        console.handle_key(key_press(KeyCode::F8, NO_MODS, None)),
        DevConsoleAction::Opened
    );
    assert!(console.is_open());
    assert_eq!(
        console.handle_key(key_press(KeyCode::F8, NO_MODS, None)),
        DevConsoleAction::Closed
    );
    assert!(!console.is_open());

    // Shift+Backquote opens cleanly and does not insert '~' into input.
    assert_eq!(
        console.handle_key(key_press(KeyCode::Backquote, SHIFT_MOD, Some("~"))),
        DevConsoleAction::Opened
    );
    assert!(console.is_open());
    assert_eq!(console.input_text(), "");

    // Escape closes when open.
    assert_eq!(
        console.handle_key(key_press(KeyCode::Escape, NO_MODS, None)),
        DevConsoleAction::Closed
    );
    assert!(!console.is_open());

    // Escape is ignored when closed.
    assert_eq!(
        console.handle_key(key_press(KeyCode::Escape, NO_MODS, None)),
        DevConsoleAction::Ignored
    );
}

#[test]
fn tokenize_handles_quotes_and_escapes() {
    assert_eq!(
        tokenize("set render.fire enhanced").unwrap(),
        vec!["set", "render.fire", "enhanced"]
    );
    assert_eq!(
        tokenize("find \"sun shadow\"").unwrap(),
        vec!["find", "sun shadow"]
    );
    assert_eq!(
        tokenize("set name 'hello world'").unwrap(),
        vec!["set", "name", "hello world"]
    );
    assert_eq!(
        tokenize("set msg \"a\\\"b\"").unwrap(),
        vec!["set", "msg", "a\"b"]
    );
    assert!(tokenize("set foo \"unterminated").is_err());
}

#[test]
fn commands_set_shorthand_toggle_reset_find_list_help_clear() {
    let mut console = DevConsole::new();
    let mut host = MockHost::default();

    // Quake-style shorthand set.
    console.execute("render.resolution_scale 1.5", &mut host);
    assert_eq!(
        console.registry.value("render.resolution_scale"),
        Some(&CvarValue::Float(1.5))
    );
    assert_eq!(host.applied.len(), 1);

    // Bare cvar name prints details.
    let before = console.entries().len();
    console.execute("render.resolution_scale", &mut host);
    assert!(console.entries().len() > before);
    assert!(
        console
            .entries()
            .iter()
            .rev()
            .take(3)
            .any(|e| e.text.contains("render.resolution_scale = 1.5"))
    );

    // Toggle bool cvar.
    console.execute("toggle render.fog", &mut host);
    assert_eq!(
        console.registry.value("render.fog"),
        Some(&CvarValue::Bool(false))
    );
    console.execute("toggle render.fog", &mut host);
    assert_eq!(
        console.registry.value("render.fog"),
        Some(&CvarValue::Bool(true))
    );

    // Toggle enum cvar cycles choices.
    console.execute("toggle render.fire", &mut host);
    assert_eq!(
        console
            .registry
            .value("render.fire")
            .and_then(CvarValue::as_str),
        Some("enhanced")
    );
    console.execute("toggle render.fire", &mut host);
    assert_eq!(
        console
            .registry
            .value("render.fire")
            .and_then(CvarValue::as_str),
        Some("off")
    );

    // Reset single cvar.
    console.execute("reset render.resolution_scale", &mut host);
    assert_eq!(
        console.registry.value("render.resolution_scale"),
        Some(&CvarValue::Float(1.0))
    );

    // Modify two and reset all.
    console.execute("set display.night_brightness 30", &mut host);
    console.execute("set audio.volume 0.5", &mut host);
    console.execute("reset all", &mut host);
    assert_eq!(
        console.registry.value("display.night_brightness"),
        Some(&CvarValue::Int(0))
    );
    assert_eq!(
        console.registry.value("audio.volume"),
        Some(&CvarValue::Float(1.0))
    );

    // list, find, help, stats, plugins, sync_status, clear.
    console.execute("list render.", &mut host);
    assert!(
        console
            .entries()
            .iter()
            .any(|e| e.text.contains("render.sampling"))
    );

    console.execute("find reverb", &mut host);
    assert!(
        console
            .entries()
            .iter()
            .any(|e| e.text.contains("audio.reverb"))
    );

    console.execute("help toggle", &mut host);
    assert!(
        console
            .entries()
            .back()
            .is_some_and(|e| e.text.contains("toggle <cvar>"))
    );

    host.plugins.push(PluginInfo {
        name: "Detail Texture Pack".to_owned(),
        checksum: 0xdead_beef,
    });
    console.execute("plugins", &mut host);
    assert!(
        console
            .entries()
            .back()
            .is_some_and(|e| e.text.contains("Detail Texture Pack") && e.text.contains("deadbeef"))
    );

    console.execute("display.frame_budget true", &mut host);
    console.execute("stats", &mut host);
    assert!(
        console
            .entries()
            .iter()
            .rev()
            .take(4)
            .any(|e| e.text.contains("Myth II") && e.text.contains("cr01"))
    );
    assert!(
        console
            .entries()
            .iter()
            .rev()
            .take(4)
            .any(|e| e.text.contains("frame budget: active"))
    );

    host.sync = Some(SyncHealth::OutOfSync { tick: 99 });
    console.execute("sync_status", &mut host);
    assert!(
        console
            .entries()
            .back()
            .is_some_and(|e| e.severity == ConsoleSeverity::Error && e.text.contains("tick 99"))
    );

    console.execute("clear", &mut host);
    assert!(console.entries().is_empty());
}

#[test]
fn cvar_bounds_and_validation_reject_invalid_values() {
    let mut console = DevConsole::new();
    let mut host = MockHost::default();

    // Out-of-bounds integer.
    console.execute("display.night_brightness 150", &mut host);
    assert_eq!(
        console.registry.value("display.night_brightness"),
        Some(&CvarValue::Int(0))
    );
    assert_eq!(
        console.entries().back().unwrap().severity,
        ConsoleSeverity::Error
    );

    // Out-of-bounds float and NaN.
    console.execute("render.resolution_scale 5.0", &mut host);
    assert_eq!(
        console.registry.value("render.resolution_scale"),
        Some(&CvarValue::Float(1.0))
    );
    console.execute("render.resolution_scale NaN", &mut host);
    assert_eq!(
        console.entries().back().unwrap().severity,
        ConsoleSeverity::Error
    );

    // Invalid enum.
    console.execute("render.fire nuclear", &mut host);
    assert_eq!(
        console
            .registry
            .value("render.fire")
            .and_then(CvarValue::as_str),
        Some("off")
    );
    assert_eq!(
        console.entries().back().unwrap().severity,
        ConsoleSeverity::Error
    );

    // Sampling alias "software" maps to "nearest".
    console.execute("render.sampling bicubic", &mut host);
    console.execute("render.sampling software", &mut host);
    assert_eq!(
        console
            .registry
            .value("render.sampling")
            .and_then(CvarValue::as_str),
        Some("nearest")
    );

    // Bool accepts on/off/1/0/yes/no.
    console.execute("render.fog off", &mut host);
    assert_eq!(
        console.registry.value("render.fog"),
        Some(&CvarValue::Bool(false))
    );
    console.execute("render.fog 1", &mut host);
    assert_eq!(
        console.registry.value("render.fog"),
        Some(&CvarValue::Bool(true))
    );
    console.execute("render.fog maybe", &mut host);
    assert_eq!(
        console.entries().back().unwrap().severity,
        ConsoleSeverity::Error
    );
}

#[test]
fn tab_completion_handles_unique_prefix_and_enum_values() {
    let mut console = DevConsole::new();
    console.open();

    // Unique command match appends trailing space.
    console.set_input_for_test("sync_st");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "sync_status ");

    // Multiple matches complete longest common prefix and log candidates.
    console.set_input_for_test("lighting.sun_");
    let before = console.entries().len();
    complete_input(&mut console);
    assert_eq!(console.input_text(), "lighting.sun_");
    assert!(console.entries().len() > before);
    assert!(
        console
            .entries()
            .back()
            .is_some_and(|e| e.text.contains("lighting.sun_azimuth")
                && e.text.contains("lighting.sun_elevation"))
    );

    // Common prefix extension when partial prefix is shorter than LCP.
    console.set_input_for_test("lighting.s");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "lighting.sun_");

    // Enum value completion for bare cvar shorthand.
    console.set_input_for_test("render.fire e");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "render.fire enhanced ");

    // Enum value completion for `set <cvar> <val>`.
    console.set_input_for_test("set render.sampling bi");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "set render.sampling bicubic ");

    // Bool value completion.
    console.set_input_for_test("render.fog f");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "render.fog false ");
}

#[test]
fn cursor_editing_history_and_scrollback_work() {
    let mut console = DevConsole::new();
    let mut host = MockHost::default();
    console.open();

    // Type "hello world"
    for ch in "hello world".chars() {
        let s = ch.to_string();
        console.handle_key(key_press(KeyCode::KeyA, NO_MODS, Some(&s)));
    }
    assert_eq!(console.input_text(), "hello world");
    assert_eq!(console.cursor_pos(), 11);

    // Home, Right, Delete
    console.handle_key(key_press(KeyCode::Home, NO_MODS, None));
    assert_eq!(console.cursor_pos(), 0);
    console.handle_key(key_press(KeyCode::ArrowRight, NO_MODS, None));
    assert_eq!(console.cursor_pos(), 1);
    console.handle_key(key_press(KeyCode::Delete, NO_MODS, None));
    assert_eq!(console.input_text(), "hllo world");

    // End, Ctrl+W deletes previous word ("world")
    console.handle_key(key_press(KeyCode::End, NO_MODS, None));
    console.handle_key(key_press(KeyCode::KeyW, CTRL_MOD, None));
    assert_eq!(console.input_text(), "hllo ");

    // Backspace deletes trailing space, Ctrl+U clears line to cursor
    console.handle_key(key_press(KeyCode::Backspace, NO_MODS, None));
    assert_eq!(console.input_text(), "hllo");
    console.handle_key(key_press(KeyCode::ArrowLeft, NO_MODS, None));
    console.handle_key(key_press(KeyCode::KeyU, CTRL_MOD, None));
    assert_eq!(console.input_text(), "o");
    assert_eq!(console.cursor_pos(), 0);

    // History navigation with draft preservation
    console.set_input_for_test("");
    console.execute("render.fog false", &mut host);
    console.execute("audio.volume 0.5", &mut host);
    console.set_input_for_test("draft");

    console.handle_key(key_press(KeyCode::ArrowUp, NO_MODS, None));
    assert_eq!(console.input_text(), "audio.volume 0.5");
    console.handle_key(key_press(KeyCode::ArrowUp, NO_MODS, None));
    assert_eq!(console.input_text(), "render.fog false");
    console.handle_key(key_press(KeyCode::ArrowDown, NO_MODS, None));
    assert_eq!(console.input_text(), "audio.volume 0.5");
    console.handle_key(key_press(KeyCode::ArrowDown, NO_MODS, None));
    assert_eq!(console.input_text(), "draft");

    // Scrollback via PageUp / PageDown / MouseWheel
    for i in 0..20 {
        console.log(ConsoleSeverity::Info, format!("line {i}"));
    }
    assert_eq!(console.scroll_offset(), 0);
    console.handle_key(key_press(KeyCode::PageUp, NO_MODS, None));
    assert_eq!(console.scroll_offset(), 6);
    assert!(console.handle_mouse_wheel(-1));
    assert_eq!(console.scroll_offset(), 3);
    console.handle_key(key_press(KeyCode::PageDown, NO_MODS, None));
    assert_eq!(console.scroll_offset(), 0);
}

#[test]
fn preset_dump_and_save_toml_patch_roundtrip() {
    let mut console = DevConsole::new();
    let mut host = MockHost::default();

    // preset.dump emits valid schema_version + lighting + fog + water sections.
    console.execute("preset.dump", &mut host);
    assert_eq!(host.dumped.len(), 1);
    let snippet = &host.dumped[0];
    assert!(snippet.contains("schema_version = 1"));
    assert!(snippet.contains("[lighting.map.cr01]"));
    assert!(snippet.contains("sun_elevation = 30.00"));
    assert!(snippet.contains("sun_azimuth = -120.00"));
    assert!(snippet.contains("sun_shadow_strength = 0.500"));
    assert!(snippet.contains("sun_softness = 1.000"));
    assert!(snippet.contains("[fog.map.cr01]"));
    assert!(snippet.contains("[water.map.cr01]"));
    assert!(snippet.contains("subsurface_scattering = 0.450"));
    assert!(snippet.contains("caustics = true"));
    assert!(snippet.contains("caustics_strength = 0.500"));
    assert!(snippet.contains("ssr = true"));
    assert!(snippet.contains("ssr_strength = 1.000"));
    assert!(snippet.contains("choppiness = 1.150"));
    assert!(snippet.contains("swell_height = 0.160"));
    assert!(snippet.contains("swell_wavelength = 11.500"));
    assert!(snippet.contains("swell_steepness = 0.450"));
    assert!(snippet.contains("shore_waves = 1.000"));
    assert!(snippet.contains("foam = true"));
    assert!(snippet.contains("foam_strength = 1.000"));
    assert!(snippet.contains("flow = true"));
    assert!(snippet.contains("flow_speed = 0.350"));

    // Pure TOML patching preserves comments and encodes values accurately.
    console.execute("display.night_brightness 20", &mut host);
    console.execute("render.resolution_scale 1.5", &mut host);
    console.execute("render.sampling sharp", &mut host);
    console.execute("render.ao high", &mut host);
    console.execute("audio.volume 0.75", &mut host);
    console.execute("audio.hrtf true", &mut host);
    console.execute("audio.reverb on", &mut host);

    let original =
        "# My comment\n[display]\nsampling = \"software\" # keep inline\n\n[sound]\nvolume = 1.0\n";
    let (patched, keys) = console.registry.patch_toml_text(original).expect("patch");
    assert_eq!(keys.len(), 7);
    assert!(patched.contains("# My comment"));
    assert!(patched.contains("sampling = \"sharp\" # keep inline"));
    assert!(patched.contains("ao = \"high\""));
    assert!(patched.contains("night_brightness = 20"));
    assert!(patched.contains("resolution_scale = 150"));
    assert!(patched.contains("volume = 0.75"));
    assert!(patched.contains("hrtf = true"));
    assert!(patched.contains("reverb = \"on\""));

    // Temp-file `save` command roundtrip on native.
    let dir = std::env::temp_dir().join(format!("mandrake-console-save-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mandrake.toml");
    std::fs::write(&path, original).unwrap();
    host.save_path = Some(path.clone());
    console.execute("save", &mut host);
    let saved_text = std::fs::read_to_string(&path).unwrap();
    assert!(saved_text.contains("ao = \"high\""));
    assert!(saved_text.contains("night_brightness = 20"));
    assert!(saved_text.contains("resolution_scale = 150"));
    assert!(saved_text.contains("hrtf = true"));
    assert!(saved_text.contains("reverb = \"on\""));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn custom_cvars_register_cleanly_for_future_features() {
    let mut console = DevConsole::new();
    // Builtin audio.hrtf and render.ao* cvars toggle and complete out of the box.
    let mut host = MockHost::default();
    assert_eq!(
        console.registry.value("audio.hrtf"),
        Some(&CvarValue::Bool(false))
    );
    console.execute("toggle audio.hrtf", &mut host);
    assert_eq!(
        console.registry.value("audio.hrtf"),
        Some(&CvarValue::Bool(true))
    );
    console.set_input_for_test("audio.hr");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "audio.hrtf ");

    assert_eq!(
        console.registry.value("render.ao"),
        Some(&CvarValue::enum_val("low", AO_CHOICES))
    );
    console.execute("toggle render.ao", &mut host);
    assert_eq!(
        console.registry.value("render.ao"),
        Some(&CvarValue::enum_val("high", AO_CHOICES))
    );
    console.execute("toggle render.ao", &mut host);
    assert_eq!(
        console.registry.value("render.ao"),
        Some(&CvarValue::enum_val("off", AO_CHOICES))
    );
    console.execute("render.ao_radius 3.25", &mut host);
    assert_eq!(
        console.registry.value("render.ao_radius"),
        Some(&CvarValue::Float(3.25))
    );
    console.execute("render.ao_strength 1.4", &mut host);
    assert_eq!(
        console.registry.value("render.ao_strength"),
        Some(&CvarValue::Float(1.4))
    );
    console.set_input_for_test("render.ao h");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "render.ao high ");

    console.registry.register(CvarMeta {
        name: "audio.loudness_norm",
        description: "Automatic loudness normalization",
        default: CvarValue::Bool(false),
        bounds: CvarBounds::None,
        toml_key: Some(CvarTomlKey::direct(&["sound"], "loudness_norm")),
    });
    console.registry.register(CvarMeta {
        name: "render.motion_blur_scale",
        description: "Custom motion blur scale factor",
        default: CvarValue::Float(1.0),
        bounds: CvarBounds::FloatRange { min: 0.0, max: 2.0 },
        toml_key: None,
    });

    console.execute("toggle audio.loudness_norm", &mut host);
    assert_eq!(
        console.registry.value("audio.loudness_norm"),
        Some(&CvarValue::Bool(true))
    );
    console.execute("render.motion_blur_scale 1.5", &mut host);
    assert_eq!(
        console.registry.value("render.motion_blur_scale"),
        Some(&CvarValue::Float(1.5))
    );

    console.set_input_for_test("audio.loud");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "audio.loudness_norm ");
}

#[test]
fn closed_renderer_emits_zero_draws_and_layout_clamps_responsively() {
    let renderer = DevConsoleRenderer::new();
    let console = DevConsole::new();
    assert!(!console.is_open());
    assert!(renderer.draws(&console, true).is_empty());

    // Floats cleanly below top status bar with 10px side margins and 8px top gap.
    let hd = ConsoleLayout::compute(1280, 720, 16, 64);
    assert_eq!(hd.panel_x, 10);
    assert_eq!(hd.panel_y, 72);
    assert_eq!(hd.panel_w, 1260);
    assert_eq!(hd.panel_h, 324);
    assert!(hd.panel_y + hd.panel_h < 720);
    assert!(hd.log_top < hd.log_bottom);
    assert!(hd.log_bottom < hd.prompt_y);
    assert!(hd.prompt_y + hd.prompt_h + 1 == hd.footer_y);
    assert!(hd.footer_y + hd.footer_h == hd.panel_h - 1);
    assert!(hd.visible_rows >= 15);

    let deck = ConsoleLayout::compute(1280, 800, 16, 0);
    assert_eq!(deck.panel_x, 10);
    assert_eq!(deck.panel_y, 8);
    assert_eq!(deck.panel_w, 1260);
    assert_eq!(deck.panel_h, 360);
    assert!(deck.visible_rows >= 15);

    let uhd = ConsoleLayout::compute(3840, 2160, 16, 64);
    assert_eq!(uhd.panel_x, 10);
    assert_eq!(uhd.panel_y, 72);
    assert_eq!(uhd.panel_w, 3820);
    assert_eq!(uhd.panel_h, 972);

    let tiny = ConsoleLayout::compute(320, 240, 16, 64);
    assert!(tiny.panel_y + tiny.panel_h <= 240);
    assert!(tiny.panel_h >= 100);
    assert!(tiny.visible_rows >= 1);
}

#[test]
fn footer_status_and_ascii_sanitization_avoid_glyph_glitches() {
    let mut console = DevConsole::new();
    console.open();
    let status = ConsoleStatus::new("Myth II", "cr01");
    assert_eq!(
        format_footer_status(status, &console),
        "Myth II  -  cr01  -  ao:low  -  hrtf:off"
    );

    let mut host = MockHost::default();
    console.execute("render.ao high", &mut host);
    console.execute("audio.hrtf true", &mut host);
    for i in 0..10 {
        console.log(ConsoleSeverity::Info, format!("line {i}"));
    }
    console.handle_key(key_press(KeyCode::PageUp, NO_MODS, None));
    assert_eq!(
        format_footer_status(status, &console),
        "[scroll +6]  -  Myth II  -  cr01  -  ao:high  -  hrtf:on"
    );
    assert_eq!(
        format_footer_status(ConsoleStatus::new("TFL", ""), &console),
        "[scroll +6]  -  TFL  -  ao:high  -  hrtf:on"
    );

    assert_eq!(to_ascii_bytes("a|b"), b"a||b");
    assert_eq!(to_ascii_bytes("a · b — c • d"), b"a - b - c - d");
    assert_eq!(
        to_ascii_bytes("? help  -  Tab complete  -  F8 / Esc close"),
        b"? help  -  Tab complete  -  F8 / Esc close"
    );
}

#[test]
fn streaming_cvars_stats_command_and_toml_save_roundtrip() {
    let mut console = DevConsole::new();
    let mut host = MockHost {
        stream: ConsoleStreamStats {
            enabled: true,
            budget_mb: 6.0,
            stats: mandrake_render::upload_budget::StreamingStats {
                queued_decodes: 2,
                pending_uploads: 5,
                completed_uploads: 18,
                bytes_uploaded_total: 3 * 1024 * 1024,
                bytes_uploaded_last_frame: 512 * 1024,
                last_frame_upload_ms: 0.42,
                hd_upgrades_completed: 12,
                detail_layers_completed: 6,
                budget_deferrals: 3,
            },
        },
        ..Default::default()
    };

    assert_eq!(
        console.registry.value("stream.enabled"),
        Some(&CvarValue::Bool(true))
    );
    assert_eq!(
        console.registry.value("stream.budget_mb"),
        Some(&CvarValue::Float(4.0))
    );

    console.execute("stream.stats", &mut host);
    let last = &console.entries().back().unwrap().text;
    assert!(last.contains("stream: on (budget 6.0 MiB)"));
    assert!(last.contains("queued 2 pending 5"));
    assert!(last.contains("hd 12 detail 6 deferrals 3"));

    console.execute("stats", &mut host);
    assert!(console.entries().back().unwrap().text.contains("stream:"));

    console.execute("stream.enabled off", &mut host);
    console.execute("stream.budget_mb 12.5", &mut host);
    console.execute("stream.budget_mb 0.1", &mut host);
    assert_eq!(
        console.registry.value("stream.enabled"),
        Some(&CvarValue::Bool(false))
    );
    assert_eq!(
        console.registry.value("stream.budget_mb"),
        Some(&CvarValue::Float(12.5))
    );

    let (patched, keys) = console
        .registry
        .patch_toml_text("[display]\nasync_streaming = true\n")
        .expect("patch");
    assert!(keys.contains(&"[display].async_streaming = false".to_owned()));
    assert!(keys.contains(&"[display].stream_budget_mb = 12.50".to_owned()));
    assert!(patched.contains("async_streaming = false"));
    assert!(patched.contains("stream_budget_mb = 12.50"));

    console.set_input_for_test("stream.");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "stream.");
}

#[test]
fn plugins_reload_and_registry_commands_and_completion() {
    let mut console = DevConsole::new();
    let mut active_map_host = MockHost::default();
    console.execute("plugins.reload", &mut active_map_host);
    let last = console.entries().back().unwrap();
    assert_eq!(last.severity, ConsoleSeverity::Error);
    assert!(last.text.contains("disabled while a map is active"));

    let mut menu_host = MockHost {
        reload_result: Some(Ok("reloaded 3 plugins".to_owned())),
        ..Default::default()
    };
    console.execute("plugins.reload", &mut menu_host);
    let last = console.entries().back().unwrap();
    assert_eq!(last.severity, ConsoleSeverity::Success);
    assert_eq!(last.text, "reloaded 3 plugins");

    console.execute("plugins.registry status", &mut menu_host);
    assert!(
        console
            .entries()
            .back()
            .unwrap()
            .text
            .contains("auto_fetch: on")
    );

    console.execute("plugins.registry auto off", &mut menu_host);
    assert!(!menu_host.registry_cfg.auto_fetch);

    console.execute(
        "plugins.registry url http://tain.totalcodex.net/r.json",
        &mut menu_host,
    );
    assert_eq!(
        console.entries().back().unwrap().severity,
        ConsoleSeverity::Error
    );

    console.execute(
        "plugins.registry url https://tain.totalcodex.net/r.json",
        &mut menu_host,
    );
    assert_eq!(
        menu_host.registry_cfg.registry_url,
        "https://tain.totalcodex.net/r.json"
    );

    console.set_input_for_test("plugins.relo");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "plugins.reload ");

    console.set_input_for_test("plugins.registry a");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "plugins.registry auto ");

    console.set_input_for_test("plugins.registry auto o");
    complete_input(&mut console);
    let completions = &console.entries().back().unwrap().text;
    assert!(completions.contains("off"));
    assert!(completions.contains("on"));

    console.execute("plugins.peer_uploads status", &mut menu_host);
    assert!(
        console
            .entries()
            .back()
            .unwrap()
            .text
            .contains("peer_uploads: off")
    );
    console.execute("plugins.peer_uploads on", &mut menu_host);
    assert!(menu_host.registry_cfg.allow_peer_uploads);
    assert!(
        console
            .entries()
            .back()
            .unwrap()
            .text
            .contains("peer_uploads: on")
    );
    console.execute("plugins.peer_uploads off", &mut menu_host);
    assert!(!menu_host.registry_cfg.allow_peer_uploads);

    console.set_input_for_test("plugins.peer_uploads s");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "plugins.peer_uploads status ");
}

#[test]
fn invite_commands_validate_and_format_links() {
    let mut console = DevConsole::new();
    let mut host = MockHost::default();

    console.execute("invite.link Play.Example.COM Dwarves42", &mut host);
    let entries: Vec<&str> = console
        .entries()
        .iter()
        .rev()
        .take(2)
        .map(|e| e.text.as_str())
        .collect();
    assert!(entries.contains(&"Invite link: https://play.example.com/join/dwarves42"));
    assert!(entries.contains(&"Desktop link: mandrake://join/play.example.com/dwarves42"));

    console.execute("invite.link bad/host room1", &mut host);
    assert_eq!(
        console.entries().back().unwrap().severity,
        ConsoleSeverity::Error
    );

    let bad_userinfo = format!("invite.join mandrake://join/user{}evil.com/abc", '@');
    console.execute(&bad_userinfo, &mut host);
    assert_eq!(
        console.entries().back().unwrap().severity,
        ConsoleSeverity::Error
    );

    console.execute(
        "invite.join mandrake://join/play.example.com/Dwarves42",
        &mut host,
    );
    let last = console.entries().back().unwrap();
    assert_eq!(last.severity, ConsoleSeverity::Success);
    assert!(last.text.contains("dwarves42"));
    assert!(last.text.contains("play.example.com"));

    console.set_input_for_test("invite.");
    complete_input(&mut console);
    let completions = &console.entries().back().unwrap().text;
    assert!(completions.contains("invite.join"));
    assert!(completions.contains("invite.link"));
}

#[test]
fn toggle_keys_respect_shift_backquote_text_input_and_f8_binding() {
    let default_controls = crate::controls::Controls::default();
    assert!(f8_bound_to_show_key_bindings(&default_controls));

    let mut console = DevConsole::new();
    let plain_backquote = DevConsoleKeyEvent {
        code: Some(KeyCode::Backquote),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::default(),
        text: Some("`"),
    };
    assert_eq!(
        console.handle_key_with_context(plain_backquote, false, false),
        DevConsoleAction::Ignored
    );
    assert!(!console.is_open());

    let shift_backquote = DevConsoleKeyEvent {
        code: Some(KeyCode::Backquote),
        pressed: true,
        repeat: false,
        modifiers: Modifiers {
            shift: true,
            ..Modifiers::default()
        },
        text: Some("~"),
    };
    assert_eq!(
        console.handle_key_with_context(shift_backquote.clone(), true, false),
        DevConsoleAction::Ignored
    );
    assert!(!console.is_open());

    let f8_ev = DevConsoleKeyEvent {
        code: Some(KeyCode::F8),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::default(),
        text: None,
    };
    assert_eq!(
        console.handle_key_with_context(f8_ev.clone(), false, false),
        DevConsoleAction::Ignored
    );
    assert!(!console.is_open());

    assert_eq!(
        console.handle_key_with_context(shift_backquote, false, false),
        DevConsoleAction::Opened
    );
    assert!(console.is_open());

    assert_eq!(
        console.handle_key_with_context(f8_ev.clone(), false, false),
        DevConsoleAction::Closed
    );
    assert!(!console.is_open());

    assert_eq!(
        console.handle_key_with_context(f8_ev, false, true),
        DevConsoleAction::Opened
    );
    assert!(console.is_open());
}

#[test]
fn ui_zoom_snaps_to_supported_levels_and_avoids_inserting_legacy_key() {
    let mut console = DevConsole::new();
    let mut host = MockHost::default();

    console.execute("display.ui_zoom 130", &mut host);
    assert_eq!(
        console.registry.get("display.ui_zoom").unwrap().value,
        CvarValue::Int(125)
    );
    assert_eq!(
        host.applied.last(),
        Some(&("display.ui_zoom".to_owned(), CvarValue::Int(125)))
    );

    let (patched_clean, _) = console
        .registry
        .patch_toml_text("[display]\nui_scale = \"native\"\n")
        .unwrap();
    assert!(
        patched_clean.contains("ui_scale = 125\n"),
        "{patched_clean}"
    );
    assert!(!patched_clean.contains("ui_zoom"), "{patched_clean}");

    console.execute("display.ui_zoom 400", &mut host);
    assert_eq!(
        console.registry.get("display.ui_zoom").unwrap().value,
        CvarValue::Int(400)
    );
    let (patched_legacy, _) = console
        .registry
        .patch_toml_text("[display]\nui_zoom = 100\nui_scale = 100\n")
        .unwrap();
    assert!(
        patched_legacy.contains("ui_zoom = 400\n"),
        "{patched_legacy}"
    );
    assert!(
        patched_legacy.contains("ui_scale = 400\n"),
        "{patched_legacy}"
    );
}

#[test]
fn fps_cap_distinguishes_auto_off_and_numeric_across_save_and_reset() {
    let mut console = DevConsole::new();
    let mut host = MockHost::default();

    assert_eq!(
        console
            .registry
            .get("display.fps_cap")
            .unwrap()
            .value
            .to_string(),
        "auto"
    );

    console.execute("display.fps_cap 0", &mut host);
    assert_eq!(
        console
            .registry
            .get("display.fps_cap")
            .unwrap()
            .value
            .to_string(),
        "off"
    );
    let (patched_off, _) = console
        .registry
        .patch_toml_text("[display]\nfps_cap = \"auto\"\n")
        .unwrap();
    assert!(patched_off.contains("fps_cap = \"off\"\n"), "{patched_off}");

    console.execute("display.fps_cap 144", &mut host);
    let (patched_num, _) = console
        .registry
        .patch_toml_text("[display]\nfps_cap = \"auto\"\n")
        .unwrap();
    assert!(patched_num.contains("fps_cap = 144\n"), "{patched_num}");
    console.registry.clear_modified_saved();

    console.execute("reset display.fps_cap", &mut host);
    assert_eq!(
        console
            .registry
            .get("display.fps_cap")
            .unwrap()
            .value
            .to_string(),
        "auto"
    );
    let (patched_auto, _) = console
        .registry
        .patch_toml_text("[display]\nfps_cap = 144\n")
        .unwrap();
    assert!(
        patched_auto.contains("fps_cap = \"auto\"\n"),
        "{patched_auto}"
    );
}

#[test]
fn water_mode_auto_volume_150_tfl_controls_table_and_registry_revision() {
    let mut console = DevConsole::new();
    let mut host = MockHost::default();
    let rev0 = console.registry.revision();

    console.execute("audio.volume 1.5", &mut host);
    assert_eq!(
        console.registry.get("audio.volume").unwrap().value,
        CvarValue::Float(1.5)
    );
    assert!(console.registry.revision() > rev0);

    console.execute("audio.volume 1.6", &mut host);
    assert_eq!(
        console.entries().back().unwrap().severity,
        ConsoleSeverity::Error
    );

    console.registry.sync_initial(
        "render.water",
        CvarValue::enum_val("off", cvar::WATER_CHOICES),
    );
    console.execute("render.water auto", &mut host);
    let (auto_toml, _) = console
        .registry
        .patch_toml_text("[display]\nwater = \"off\"\n[water.map.cust]\nturbidity = 1.0\n")
        .unwrap();
    assert!(auto_toml.contains("water = \"enhanced\"\n"), "{auto_toml}");
    assert!(
        auto_toml.contains("water_maps = [\"85tl\", \"85tn\", \"cust\"]\n"),
        "{auto_toml}"
    );

    console.execute("render.water enhanced", &mut host);
    let (enh_toml, _) = console.registry.patch_toml_text(&auto_toml).unwrap();
    assert!(enh_toml.contains("water = \"enhanced\"\n"), "{enh_toml}");
    assert!(enh_toml.contains("water_maps = []\n"), "{enh_toml}");

    console.execute("render.water low-auto", &mut host);
    let (low_auto_toml, _) = console.registry.patch_toml_text(&enh_toml).unwrap();
    assert!(
        low_auto_toml.contains("water = \"low\"\n"),
        "{low_auto_toml}"
    );
    assert!(
        low_auto_toml.contains("water_maps = [\"85tl\", \"85tn\", \"cust\"]\n"),
        "{low_auto_toml}"
    );

    console.execute("render.water low", &mut host);
    let (low_toml, _) = console.registry.patch_toml_text(&low_auto_toml).unwrap();
    assert!(low_toml.contains("water = \"low\"\n"), "{low_toml}");
    assert!(low_toml.contains("water_maps = []\n"), "{low_toml}");

    assert_eq!(
        crate::dev_console::host_common::water_mode_to_cvar(Some(crate::args::Water::Low), &[],),
        "low"
    );
    assert_eq!(
        crate::dev_console::host_common::water_mode_to_cvar(
            Some(crate::args::Water::Low),
            &["85tl".to_owned()],
        ),
        "low-auto"
    );
    let (parsed_low, parsed_low_maps) =
        crate::dev_console::host_common::parse_water_mode_cvar("low", &["85tl".to_owned()])
            .unwrap();
    assert_eq!(parsed_low, Some(crate::args::Water::Low));
    assert!(parsed_low_maps.is_empty());
    let (parsed_low_auto, parsed_low_auto_maps) =
        crate::dev_console::host_common::parse_water_mode_cvar("low-auto", &["85tl".to_owned()])
            .unwrap();
    assert_eq!(parsed_low_auto, Some(crate::args::Water::Low));
    assert_eq!(parsed_low_auto_maps, vec!["85tl".to_owned()]);

    console
        .registry
        .set_controls_options_table(&["tfl", "controls", "options"]);
    console.execute("camera.edge_scroll false", &mut host);
    let (tfl_toml, _) = console
        .registry
        .patch_toml_text("[controls.options]\nenable_mouse_movement = true\n")
        .unwrap();
    assert!(tfl_toml.contains("[tfl.controls.options]\n"), "{tfl_toml}");
    assert!(
        tfl_toml.contains("[controls.options]\nenable_mouse_movement = true\n"),
        "{tfl_toml}"
    );
}

#[test]
fn save_refuses_readonly_launcher_shipped_preset_path() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-console-shipped-save-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let shipped_dir = dir.join("shipped");
    std::fs::create_dir_all(&shipped_dir).unwrap();
    let shipped_file = shipped_dir.join("mandrake.modernretro.toml");
    let initial = "[display]\nsampling = \"sharp\"\n";
    std::fs::write(&shipped_file, initial).unwrap();

    let mut console = DevConsole::new();
    let mut host = MockHost {
        save_path: Some(shipped_file.clone()),
        ..MockHost::default()
    };
    console.execute("render.sampling linear", &mut host);
    console.execute("save", &mut host);

    let last = console.entries().back().unwrap();
    assert_eq!(last.severity, ConsoleSeverity::Error);
    assert!(
        last.text.contains("read-only shipped preset"),
        "{}",
        last.text
    );
    assert_eq!(std::fs::read_to_string(&shipped_file).unwrap(), initial);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preset_dump_quotes_special_mesh_id_validates_in_per_map_and_handles_m3_and_menu() {
    let mut data = MockHost::default().preset_dump_data();
    data.mesh_id = "a.b".to_owned();
    let snippet = commands::format_preset_dump(&data);
    assert!(snippet.contains("[lighting.map.\"a.b\"]"), "{snippet}");
    assert!(snippet.contains("[fog.map.\"a.b\"]"), "{snippet}");
    assert!(snippet.contains("[water.map.\"a.b\"]"), "{snippet}");
    mandrake_conf::validate_per_map_toml(&snippet)
        .expect("preset.dump output must validate in Launcher Per-Map Options");
    let merged = mandrake_conf::merge_per_map_toml("[display]\nsampling = \"sharp\"\n", &snippet)
        .expect("preset.dump output must merge cleanly");
    assert!(!merged.contains("schema_version"), "{merged}");

    struct CustomDumpHost {
        inner: MockHost,
        dump: PresetDumpData,
    }
    impl DevConsoleHost for CustomDumpHost {
        fn apply_cvar(&mut self, n: &str, v: &CvarValue) -> Result<Option<String>, String> {
            self.inner.apply_cvar(n, v)
        }
        fn stats(&self) -> ConsoleStats {
            self.inner.stats()
        }
        fn stream_stats(&self) -> ConsoleStreamStats {
            self.inner.stream_stats()
        }
        fn plugins(&self) -> Vec<PluginInfo> {
            self.inner.plugins()
        }
        fn sync_status(&self) -> SyncHealth {
            self.inner.sync_status()
        }
        fn preset_dump_data(&self) -> PresetDumpData {
            self.dump.clone()
        }
        fn save_path(&self) -> Option<PathBuf> {
            self.inner.save_path()
        }
    }

    let mut console = DevConsole::new();
    let mut m3_host = CustomDumpHost {
        inner: MockHost::default(),
        dump: PresetDumpData {
            game: Game::Myth3,
            mesh_id: "m301".to_owned(),
            lighting: None,
            fog: None,
            fog_enabled: false,
            water_enhanced: false,
            water: None,
        },
    };
    console.execute("preset.dump", &mut m3_host);
    let m3_msg = console.entries().back().unwrap();
    assert_eq!(m3_msg.severity, ConsoleSeverity::Info);
    assert!(m3_msg.text.contains("Myth III"), "{}", m3_msg.text);

    let mut menu_host = CustomDumpHost {
        inner: MockHost::default(),
        dump: PresetDumpData {
            game: Game::Myth2,
            mesh_id: "none".to_owned(),
            lighting: None,
            fog: None,
            fog_enabled: false,
            water_enhanced: false,
            water: None,
        },
    };
    console.execute("preset.dump", &mut menu_host);
    let menu_msg = console.entries().back().unwrap();
    assert_eq!(menu_msg.severity, ConsoleSeverity::Info);
    assert!(
        menu_msg.text.contains("load a Myth II"),
        "{}",
        menu_msg.text
    );
}

#[test]
fn sun_softness_cvar_bounds_completion_and_preset_dump_formatting() {
    let mut console = DevConsole::new();
    let mut host = MockHost::default();

    assert_eq!(
        console.registry.value("lighting.sun_softness"),
        Some(&CvarValue::Float(mandrake_render::DEFAULT_SUN_SOFTNESS))
    );
    assert!(
        console
            .registry
            .get("lighting.sun_softness")
            .unwrap()
            .meta
            .toml_key
            .is_none()
    );

    console.open();
    console.set_input_for_test("lighting.sun_so");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "lighting.sun_softness ");

    console.execute("lighting.sun_softness 0.0", &mut host);
    assert_eq!(
        console.registry.value("lighting.sun_softness"),
        Some(&CvarValue::Float(0.0))
    );
    assert_eq!(
        host.applied.last(),
        Some(&("lighting.sun_softness".to_owned(), CvarValue::Float(0.0)))
    );

    console.execute("lighting.sun_softness 1.75", &mut host);
    assert_eq!(
        console.registry.value("lighting.sun_softness"),
        Some(&CvarValue::Float(1.75))
    );

    console.execute("lighting.sun_softness 3.0", &mut host);
    assert_eq!(
        console.registry.value("lighting.sun_softness"),
        Some(&CvarValue::Float(3.0))
    );

    console.execute("lighting.sun_softness -0.1", &mut host);
    assert_eq!(
        console.entries().back().unwrap().severity,
        ConsoleSeverity::Error
    );
    assert_eq!(
        console.registry.value("lighting.sun_softness"),
        Some(&CvarValue::Float(3.0))
    );

    console.execute("lighting.sun_softness 3.1", &mut host);
    assert_eq!(
        console.entries().back().unwrap().severity,
        ConsoleSeverity::Error
    );
    assert_eq!(
        console.registry.value("lighting.sun_softness"),
        Some(&CvarValue::Float(3.0))
    );

    let (patched, keys) = console
        .registry
        .patch_toml_text("[display]\nsampling = \"sharp\"\n")
        .unwrap();
    assert!(keys.is_empty());
    assert_eq!(patched, "[display]\nsampling = \"sharp\"\n");

    let mut data = host.preset_dump_data();
    data.game = Game::Tfl;
    data.mesh_id = "03di".to_owned();
    data.lighting
        .as_mut()
        .unwrap()
        .sun
        .as_mut()
        .unwrap()
        .softness = 1.75;
    let snippet = commands::format_preset_dump(&data);
    assert!(snippet.contains("[lighting.tfl.map.03di]\n"), "{snippet}");
    assert!(
        snippet.contains("sun_shadow_strength = 0.500\nsun_softness = 1.750\n"),
        "{snippet}"
    );
    mandrake_conf::validate_per_map_toml(&snippet)
        .expect("preset.dump sun_softness must validate in per-map TOML");

    let custom_sun = crate::lighting::DirectionalSun {
        elevation: 18.0,
        azimuth: -90.0,
        color: [1.0, 0.9, 0.7],
        intensity: 0.8,
        shadow_strength: 0.65,
        softness: 2.25,
    };
    host_common::sync_sun_cvars_initial(&mut console.registry, Some(custom_sun));
    assert_eq!(
        console.registry.value("render.sun_shadows"),
        Some(&CvarValue::Bool(true))
    );
    assert_eq!(
        console.registry.value("lighting.sun_softness"),
        Some(&CvarValue::Float(2.25))
    );
    assert!(
        !console
            .registry
            .get("lighting.sun_softness")
            .unwrap()
            .modified
    );

    let mut reloaded_sun = custom_sun;
    reloaded_sun.softness = 0.45;
    host_common::sync_sun_cvars_live(&mut console.registry, Some(reloaded_sun), true);
    assert_eq!(
        console.registry.value("lighting.sun_softness"),
        Some(&CvarValue::Float(0.45))
    );
    host_common::sync_sun_cvars_live(&mut console.registry, None, true);
    assert_eq!(
        console.registry.value("render.sun_shadows"),
        Some(&CvarValue::Bool(false))
    );
    assert_eq!(
        console.registry.value("lighting.sun_softness"),
        Some(&CvarValue::Float(mandrake_render::DEFAULT_SUN_SOFTNESS))
    );
}

#[test]
fn modern_mouse_cvar_live_apply_sync_and_myth2_tfl_toml_persistence() {
    use super::host_common::{CommonConsoleContext, sync_camera_cvars};
    use crate::controls::ControlOptions;

    let mut console = DevConsole::new();
    let mut host = MockHost::default();

    assert_eq!(
        console.registry.value("camera.modern_mouse"),
        Some(&CvarValue::Bool(false))
    );

    let mut initial_opts = ControlOptions {
        modern_mouse_controls: true,
        ..ControlOptions::default()
    };
    sync_camera_cvars(&mut console.registry, &initial_opts);
    assert_eq!(
        console.registry.value("camera.modern_mouse"),
        Some(&CvarValue::Bool(true))
    );
    assert!(
        !console
            .registry
            .get("camera.modern_mouse")
            .unwrap()
            .modified
    );

    let mut fps_cap_override = None;
    let mut resolution_scale = 1.0_f32;
    let mut ao_config = mandrake_render::GtaoConfig::default();
    {
        let mut ctx = CommonConsoleContext {
            fps_cap_override: &mut fps_cap_override,
            resolution_scale: &mut resolution_scale,
            ao_config: &mut ao_config,
            audio_link: None,
            control_options: &mut initial_opts,
        };
        assert_eq!(
            ctx.try_apply("camera.modern_mouse", &CvarValue::Bool(false)),
            Some(Ok(None))
        );
    }
    assert!(!initial_opts.modern_mouse_controls);

    sync_camera_cvars(&mut console.registry, &ControlOptions::default());
    console.open();
    console.set_input_for_test("camera.mo");
    complete_input(&mut console);
    let completions = &console.entries().back().unwrap().text;
    assert!(completions.contains("camera.modern_mouse"));
    assert!(completions.contains("camera.mouse_wheel"));

    console.set_input_for_test("camera.mod");
    complete_input(&mut console);
    assert_eq!(console.input_text(), "camera.modern_mouse ");

    console.execute("toggle camera.modern_mouse", &mut host);
    assert_eq!(
        console.registry.value("camera.modern_mouse"),
        Some(&CvarValue::Bool(true))
    );
    assert_eq!(
        host.applied.last(),
        Some(&("camera.modern_mouse".to_owned(), CvarValue::Bool(true)))
    );

    let base_toml = "[controls.options]\nmodern_mouse_controls = false\n\n[tfl.controls.options]\nmodern_mouse_controls = false\n";
    let (myth2_patched, myth2_keys) = console.registry.patch_toml_text(base_toml).unwrap();
    assert_eq!(
        myth2_keys,
        vec!["[controls.options].modern_mouse_controls = true".to_owned()]
    );
    assert!(
        myth2_patched.contains("[controls.options]\nmodern_mouse_controls = true\n"),
        "{myth2_patched}"
    );
    assert!(
        myth2_patched.contains("[tfl.controls.options]\nmodern_mouse_controls = false\n"),
        "{myth2_patched}"
    );

    console
        .registry
        .set_controls_options_table(&["tfl", "controls", "options"]);
    let (tfl_patched, tfl_keys) = console.registry.patch_toml_text(base_toml).unwrap();
    assert_eq!(
        tfl_keys,
        vec!["[tfl.controls.options].modern_mouse_controls = true".to_owned()]
    );
    assert!(
        tfl_patched.contains("[controls.options]\nmodern_mouse_controls = false\n"),
        "{tfl_patched}"
    );
    assert!(
        tfl_patched.contains("[tfl.controls.options]\nmodern_mouse_controls = true\n"),
        "{tfl_patched}"
    );

    let shipped = include_str!("../../mandrake.default.toml");
    let tfl_section = shipped
        .split("[tfl.controls.options]")
        .nth(1)
        .expect("tfl.controls.options table in mandrake.default.toml");
    assert!(tfl_section.contains("\nconfine_cursor = true"));
}

#[test]
fn water_swell_cvars_validate_bounds_and_patch_toml() {
    let mut console = DevConsole::new();
    let mut host = MockHost::default();

    assert_eq!(
        console.registry.value("water.swell_height"),
        Some(&CvarValue::Float(0.16))
    );
    assert_eq!(
        console.registry.value("water.swell_wavelength"),
        Some(&CvarValue::Float(11.5))
    );
    assert_eq!(
        console.registry.value("water.swell_steepness"),
        Some(&CvarValue::Float(0.45))
    );
    assert_eq!(
        console.registry.value("water.shore_waves"),
        Some(&CvarValue::Float(1.0))
    );

    console.execute("water.swell_height 0.35", &mut host);
    console.execute("water.swell_wavelength 16.5", &mut host);
    console.execute("water.swell_steepness 0.65", &mut host);
    console.execute("water.shore_waves 0.25", &mut host);
    assert_eq!(
        console.registry.value("water.swell_height"),
        Some(&CvarValue::Float(0.35))
    );
    assert_eq!(
        console.registry.value("water.swell_wavelength"),
        Some(&CvarValue::Float(16.5))
    );
    assert_eq!(
        console.registry.value("water.swell_steepness"),
        Some(&CvarValue::Float(0.65))
    );
    assert_eq!(
        console.registry.value("water.shore_waves"),
        Some(&CvarValue::Float(0.25))
    );

    console.execute("water.swell_wavelength 1.0", &mut host);
    assert_eq!(
        console.entries().back().unwrap().severity,
        ConsoleSeverity::Error
    );
    assert_eq!(
        console.registry.value("water.swell_wavelength"),
        Some(&CvarValue::Float(16.5))
    );

    console.execute("water.shore_waves 1.5", &mut host);
    assert_eq!(
        console.entries().back().unwrap().severity,
        ConsoleSeverity::Error
    );
    assert_eq!(
        console.registry.value("water.shore_waves"),
        Some(&CvarValue::Float(0.25))
    );

    let (patched, keys) = console
        .registry
        .patch_toml_text("[water]\nchoppiness = 1.15\n")
        .expect("patch water swell");
    assert_eq!(keys.len(), 4);
    assert!(patched.contains("swell_height = 0.35"), "{patched}");
    assert!(patched.contains("swell_wavelength = 16.50"), "{patched}");
    assert!(patched.contains("swell_steepness = 0.65"), "{patched}");
    assert!(patched.contains("shore_waves = 0.25"), "{patched}");
}
