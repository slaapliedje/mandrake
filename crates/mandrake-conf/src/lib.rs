pub mod controls;
pub mod controls_tfl;
pub mod plugins;
pub mod preferences;
pub mod toml_patch;

pub const DEFAULT_CONF_TOML: &str = include_str!("../../mandrake-client/mandrake.default.toml");
pub const ORIGINAL_TEMPLATE_TOML: &str =
    include_str!("../../mandrake-client/mandrake.original.toml");
pub const MODERNRETRO_TEMPLATE_TOML: &str =
    include_str!("../../mandrake-client/mandrake.modernretro.toml");
pub const LEFT_HANDED_TOML: &str = include_str!("../../mandrake-client/controls.left_handed.toml");

pub use controls::{
    ActionGroup, Binding, CapsLock, ControlAction, ControlOptions, Controls, ControlsConfig,
    ControlsProfile, ControlsSet, DEFAULT_CONTROLS_TOML, Diagnostic, HeldKeys, HorizMouseMovement,
    KEY_NAMES, LEFT_HANDED_CAMERA_BINDINGS, LayoutPreset, Modifiers, MouseWheel, MythKey, PRESETS,
    RIGHT_HANDED_CAMERA_BINDINGS, RightClick, TFL_PRESETS, format_binding_list, line_of,
    read_controls_profile, read_controls_set, write_controls_profile, write_controls_set,
};
pub use plugins::{
    AddonChoice, DEFAULT_PROFILE_NAME, EnhancementMode, M3PluginProfile, Myth2PluginProfile,
    PLUGINS_CONFIG_FILENAME, PluginGame, PluginProfilesConfig, TflPluginProfile,
};
pub use preferences::{
    CutsceneFilterPref, EnhancedWaterPref, FirePref, FogPref, FpsCapPref, HdrPref, MenuArtPref,
    PreferencesPreset, PreferencesState, PresetId, RESOLUTION_SCALE_DEFAULT, RESOLUTION_SCALE_MAX,
    RESOLUTION_SCALE_MIN, ReverbPref, SOUND_3D_DEFAULT, SamplingPref, ShippedPreset,
    SpriteFilterPref, TflSelectionPref, TflSoundRulesPref, TflStatusBarPref, UiFilterPref,
    UiScalePref, compute_configured_water_maps, custom_preset_filename, extract_display_water_maps,
    extract_water_map_ids, parse_custom_preset_filename, parse_resolution_scale_item,
    parse_resolution_scale_str, read_preferences, read_resolution_scale, shipped_base_preferences,
    shipped_water_map_ids, sync_configured_water_maps_after_per_map, validate_custom_name,
    write_preferences, write_resolution_scale,
};
pub use toml_patch::{
    ConfiguredGamePaths, Header, M3_DISPLAY_PRESET_KEYS, Moved, NEW_FILE_HEADER, OLD_LOOK_KEYS,
    PRESET_KEYS, SOUND_PRESET_KEYS, TablePath, TableSlice, Value, header_line, key_repr,
    line_number_at, lines_by_header, m3_display_preset_flags, nested, preset_flags,
    read_game_paths, remove_keys, shipped_table, slice_table, sorted_headers, sound_preset_flags,
    split_table, table_at, table_text, toml_string, with_new_look_keys, with_table_of, with_values,
    written_inline,
};

#[cfg(not(target_arch = "wasm32"))]
pub use toml_patch::{remove_file_keys, set_file_values, write_replacing};
