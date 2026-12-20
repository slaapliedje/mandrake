use std::path::Path;

pub use mandrake_conf::preferences::{
    ASYNC_STREAMING_DEFAULT, AoPref, FirePref, HRTF_DEFAULT, NIGHT_BRIGHTNESS_DEFAULT,
    NIGHT_BRIGHTNESS_MAX, NIGHT_BRIGHTNESS_MIN, NIGHT_BRIGHTNESS_STEP, RESOLUTION_SCALE_DEFAULT,
    RESOLUTION_SCALE_MAX, RESOLUTION_SCALE_MIN, ReverbPref, SOUND_3D_DEFAULT,
    STREAM_BUDGET_TENTHS_DEFAULT, STREAM_BUDGET_TENTHS_MAX, STREAM_BUDGET_TENTHS_MIN,
    clamp_night_brightness, compute_configured_water_maps, extract_display_water_maps,
    extract_water_map_ids, format_night_brightness_label, parse_night_brightness_item,
    parse_night_brightness_str, parse_resolution_scale_item, parse_resolution_scale_str,
    parse_stream_budget_tenths_item, read_preferences, read_resolution_scale,
    shipped_base_preferences, shipped_water_map_ids, step_night_brightness,
    sync_configured_water_maps_after_per_map, write_preferences, write_resolution_scale,
};
pub use mandrake_conf::toml_patch::{
    ConfiguredGamePaths, ExperimentalConfig, Header, MetaserverHostOverrides, NET_PROFILE_HEADER,
    NET_PROFILE_NAME, NEW_FILE_HEADER, TablePath, Value, key_repr, line_number_at, lines_by_header,
    read_experimental_config, read_experimental_config_file, read_metaserver_host_overrides,
    read_metaserver_host_overrides_from_dir, remove_file_keys, remove_keys, set_file_values,
    sorted_headers, table_at, toml_string, validate_metaserver_host_override, with_values,
    write_experimental_config, write_experimental_config_file, write_metaserver_host_overrides,
    write_metaserver_host_overrides_file, write_replacing, write_replacing_private,
};

use crate::user_dirs::home_dir;

pub fn read_game_paths(text: &str, base_dir: Option<&Path>) -> ConfiguredGamePaths {
    let home = home_dir();
    mandrake_conf::read_game_paths(text, base_dir, home.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_conf::MenuArtPref;

    #[test]
    fn sound_3d_reverb_and_fire_toml_round_trip() {
        let base = read_preferences("").expect("empty");
        assert!(base.sound_3d);
        assert!(!base.hrtf);
        assert_eq!(base.reverb, ReverbPref::Auto);
        assert_eq!(base.fire, FirePref::Off);
        assert_eq!(base.ao, AoPref::Off);
        assert_eq!(base.resolution_scale_pct, 100);

        let initial = "\
# Player header
[display]
sampling = \"software\"
ao = \"low\" # inline ao note
fire = \"off\" # inline fire note

[sound]
# Keep volume comment
volume = 0.85 # inline volume note
sound_3d = true # inline 3d note
hrtf = false # inline hrtf note
reverb = \"auto\" # inline reverb note
";

        for (sound_3d, hrtf, reverb, fire) in [
            (true, false, ReverbPref::Auto, FirePref::Off),
            (true, true, ReverbPref::On, FirePref::Enhanced),
            (true, false, ReverbPref::Off, FirePref::Off),
            (false, true, ReverbPref::On, FirePref::Enhanced),
            (false, false, ReverbPref::Off, FirePref::Off),
        ] {
            let mut prefs = read_preferences(initial).expect("read initial");
            prefs.sound_3d = sound_3d;
            prefs.hrtf = hrtf;
            prefs.reverb = reverb;
            prefs.ao = if fire == FirePref::Enhanced {
                AoPref::High
            } else {
                AoPref::Off
            };
            prefs.fire = fire;
            prefs.resolution_scale_pct = 125;

            let patched = write_preferences(initial, &prefs).expect("patch prefs");
            assert!(patched.contains("# Player header"));
            assert!(patched.contains("# Keep volume comment"));
            assert!(patched.contains("# inline volume note"));
            assert!(patched.contains("# inline 3d note"));
            assert!(patched.contains("# inline hrtf note"));
            assert!(patched.contains("# inline reverb note"));
            assert!(patched.contains("# inline ao note"));
            assert!(patched.contains("# inline fire note"));
            let reloaded = read_preferences(&patched).expect("read back");
            assert_eq!(reloaded, prefs);
        }
    }

    #[test]
    fn sound_and_fire_prefs_parse_aliases_and_fall_back_on_invalid() {
        let a = read_preferences(
            "[display]\nfire = \"ENHANCED\"\n[sound]\nsound_3d = \"off\"\nreverb = \"ON\"\n",
        )
        .expect("parse aliases");
        assert_eq!(a.fire, FirePref::Enhanced);
        assert!(!a.sound_3d);
        assert_eq!(a.reverb, ReverbPref::On);

        let b = read_preferences(
            "[display]\nfire = true\n[sound]\nsound_3d = \"on\"\nreverb = false\n",
        )
        .expect("parse bools");
        assert_eq!(b.fire, FirePref::Enhanced);
        assert!(b.sound_3d);
        assert_eq!(b.reverb, ReverbPref::Off);

        let c = read_preferences(
            "[display]\nfire = \"lava\"\n[sound]\nsound_3d = 123\nreverb = \"cave\"\n",
        )
        .expect("parse invalid");
        assert_eq!(c.fire, FirePref::Off);
        assert!(c.sound_3d);
        assert_eq!(c.reverb, ReverbPref::Auto);
    }

    #[test]
    fn menu_art_custom_plugin_round_trips_without_clobbering() {
        let initial = "\
[interface]
fullscreen = true
menu_art = \"Expansive Interface 1024x768\" # custom interface
";
        let prefs = read_preferences(initial).expect("read custom menu_art");
        assert_eq!(
            prefs.menu_art,
            MenuArtPref::Plugin("Expansive Interface 1024x768".to_owned())
        );

        let mut modified = prefs.clone();
        modified.fullscreen = false;
        let patched = write_preferences(initial, &modified).expect("write prefs");
        assert!(patched.contains("menu_art = \"Expansive Interface 1024x768\" # custom interface"));
        assert_eq!(read_preferences(&patched).expect("read back"), modified);

        for art in [
            MenuArtPref::Art800x600,
            MenuArtPref::Stock,
            MenuArtPref::Plugin("Missing Custom Pack".to_owned()),
        ] {
            let mut next = modified.clone();
            next.menu_art = art.clone();
            let written = write_preferences(&patched, &next).expect("write variant");
            assert_eq!(
                read_preferences(&written).expect("read variant").menu_art,
                art
            );
        }

        let blank = "[interface]\nmenu_art = \"   \"\n";
        assert_eq!(
            read_preferences(blank).expect("blank menu_art").menu_art,
            MenuArtPref::Art800x600
        );
    }

    #[test]
    fn m3_ragdolls_parses_switches_and_round_trips_preserving_comments() {
        assert!(!read_preferences("").expect("empty").m3_ragdolls);
        assert!(
            !read_preferences("[display.m3]\n")
                .expect("empty table")
                .m3_ragdolls
        );

        for (raw, expected) in [
            ("true", true),
            ("false", false),
            ("\"on\"", true),
            ("\"off\"", false),
            ("\"true\"", true),
            ("\"false\"", false),
            ("\"ON\"", true),
            ("\"OFF\"", false),
            ("123", false),
            ("\"maybe\"", false),
        ] {
            let text = format!("[display.m3]\nragdolls = {raw}\n");
            assert_eq!(
                read_preferences(&text).expect("parse switch").m3_ragdolls,
                expected,
                "{raw}"
            );
        }

        let initial = "\
# Player header
[display]
sampling = \"software\"

[display.m3]
# Keep Myth III comment
ragdolls = false # inline ragdoll note
";
        let mut prefs = read_preferences(initial).expect("read initial");
        assert!(!prefs.m3_ragdolls);

        prefs.m3_ragdolls = true;
        let enabled = write_preferences(initial, &prefs).expect("write true");
        assert!(enabled.contains("# Player header"));
        assert!(enabled.contains("# Keep Myth III comment"));
        assert!(enabled.contains("ragdolls = true # inline ragdoll note"));
        assert!(read_preferences(&enabled).expect("read true").m3_ragdolls);

        prefs.m3_ragdolls = false;
        let disabled = write_preferences(&enabled, &prefs).expect("write false");
        assert!(disabled.contains("# Keep Myth III comment"));
        assert!(disabled.contains("ragdolls = false # inline ragdoll note"));
        assert!(!read_preferences(&disabled).expect("read false").m3_ragdolls);
    }
}
