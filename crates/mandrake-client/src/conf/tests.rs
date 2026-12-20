use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("m2-conf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn words(list: &[&str]) -> Vec<OsString> {
    std::iter::once("mandrake")
        .chain(list.iter().copied())
        .map(OsString::from)
        .collect()
}

#[test]
fn a_bare_conf_name_is_in_the_config_folder() {
    let folder = Path::new("/test-home/.config/mandrake");
    let at = |conf: &str| resolve_in(Path::new(conf), Some(folder));
    assert_eq!(
        at("mandrake.modernretro.toml"),
        folder.join("mandrake.modernretro.toml")
    );
    assert_eq!(at("./mandrake.x.toml"), PathBuf::from("./mandrake.x.toml"));
    assert_eq!(at("setups/x.toml"), PathBuf::from("setups/x.toml"));
    assert_eq!(at("/tmp/x.toml"), PathBuf::from("/tmp/x.toml"));
    assert_eq!(
        resolve_in(Path::new("x.toml"), None),
        PathBuf::from("x.toml")
    );
    assert_eq!(to_read(None, true), None);
    assert_eq!(
        to_read(Some(Path::new("/tmp/x.toml")), true).as_deref(),
        Some(Path::new("/tmp/x.toml"))
    );
}

#[test]
fn a_missing_conf_file_is_an_error() {
    let dir = scratch("missing");
    let path = dir.join("nothing.toml");
    let e = parse_args(words(&["--conf", path.to_str().unwrap()])).unwrap_err();
    let shown = e.to_string();
    assert!(
        shown.contains("no such file") && shown.contains("nothing.toml"),
        "{shown}"
    );
    assert!(parse_args(words(&["--headless"])).is_ok());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_flags_beat_the_file_and_the_file_beats_the_defaults() {
    use crate::args::{Fog, Lighting, Water};
    use crate::ui_scale::{Sampling, UiFilter};
    let dir = scratch("order");
    let path = dir.join("mandrake.modernretro.toml");
    std::fs::write(
        &path,
        "[display]\nui_filter = \"lanczos2\"\nsprite_filter = \"sharp\"\nsampling = \"software\"\n\
         lighting = true\nfog = \"on\"\nui_scale = 200\nwater = \"enhanced\"\n\
         water_maps = [\"85tl\", \"85tk\"]\nbad = 1\n",
    )
    .unwrap();
    let conf = path.to_str().unwrap();
    let none = parse_args(words(&["--headless"])).unwrap();
    assert_eq!(
        (none.sampling, none.lighting, none.fog, none.ui_filter),
        (Sampling::Software, None, None, None)
    );
    let file = parse_args(words(&["--conf", conf, "--headless"])).unwrap();
    assert_eq!(file.conf.as_deref(), Some(path.as_path()));
    assert_eq!(file.ui_filter, Some(UiFilter::Lanczos2));
    assert_eq!(file.sprite_filter, Some(UiFilter::Sharp));
    assert_eq!(file.lighting, Some(Lighting::On));
    assert_eq!(file.fog, Some(Fog::On));
    assert_eq!(file.water, Some(Water::Enhanced));
    assert_eq!(file.water_maps, ["85tl", "85tk"]);
    assert!(file.ui_scale.is_some());
    let flags = parse_args(words(&[
        "--sampling",
        "linear",
        "--conf",
        conf,
        "--lighting",
        "off",
        "--fog",
        "engine",
    ]))
    .unwrap();
    assert_eq!(flags.sampling, Sampling::Linear);
    assert_eq!(flags.lighting, Some(Lighting::Off));
    assert_eq!(flags.fog, Some(Fog::Engine));
    assert_eq!(
        flags.ui_filter,
        Some(UiFilter::Lanczos2),
        "the file's still"
    );
    std::fs::write(&path, "[display]\nsampling = \"blurry\"\nfog = \"off\"\n").unwrap();
    let bad = parse_args(words(&["--conf", conf])).unwrap();
    assert_eq!(
        (bad.sampling, bad.fog),
        (Sampling::Software, Some(Fog::Off))
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_shipped_presets_parse() {
    use crate::ui_scale::{Sampling, UiFilter};
    let dir = scratch("presets");
    for (name, text) in [
        (
            "mandrake.original.toml",
            include_str!("../../mandrake.original.toml"),
        ),
        (
            "mandrake.modernretro.toml",
            include_str!("../../mandrake.modernretro.toml"),
        ),
    ] {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        let args = parse_args(words(&["--conf", path.to_str().unwrap()])).unwrap();
        assert_eq!(args.water, Some(crate::args::Water::Enhanced), "{name}");
        assert!(crate::args::water_enhanced_on(&args, "85tl"), "{name}");
        assert!(!crate::args::water_enhanced_on(&args, "01bt"), "{name}");
        let interface = crate::interface_config::load(args.conf.as_deref(), true);
        if name.contains("original") {
            assert_eq!(args.sampling, Sampling::Linear);
            assert_eq!(args.ui_filter, Some(UiFilter::Nearest));
            assert!(interface.control_bar);
            assert_eq!(args.m3_ragdolls, Some(crate::args::M3Ragdolls::Off));
            assert!(!args.m3_ragdolls_enabled());
            assert!(!args.fire_enhanced_enabled());
            assert_eq!(args.ao, Some(crate::args::Ao::Off));
            assert_eq!(args.ao_quality(), mandrake_render::AoQuality::Off);
        } else {
            assert_eq!(args.ui_filter, Some(UiFilter::Lanczos2));
            assert_eq!(args.lighting, Some(crate::args::Lighting::On));
            assert!(!interface.control_bar);
            assert_eq!(args.m3_ragdolls, Some(crate::args::M3Ragdolls::On));
            assert!(args.m3_ragdolls_enabled());
            assert_eq!(args.fire, Some(crate::args::Fire::Enhanced));
            assert!(args.fire_enhanced_enabled());
            assert_eq!(args.ao, Some(crate::args::Ao::Off));
            assert_eq!(args.ao_quality(), mandrake_render::AoQuality::Off);
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn writing_back_keeps_an_unrelated_comment() {
    let mine = "# my setup\n[display]\nui_zoom = 125 # Ctrl +/-\nvsync = true\n\n\
                [controls.bindings]\n# camera\nmove_forward = \"W\"   # forward\n\n\
                [net]\nname = \"Old\"\n\n# keep me\n[fog.default]\nopacity = 0.2\n";
    let zoom = with_values(mine, &["display"], &[("ui_zoom", 200i64.into())]).unwrap();
    assert_eq!(zoom, mine.replace("ui_zoom = 125", "ui_zoom = 200"));
    let bound = with_values(
        &zoom,
        &["controls", "bindings"],
        &[("move_forward", "Up Arrow".into())],
    )
    .unwrap();
    assert_eq!(
        bound,
        zoom.replace("move_forward = \"W\"", "move_forward = \"Up Arrow\"")
    );
    let named = with_values(&bound, &["net"], &[("name", "Ranger".into())]).unwrap();
    assert_eq!(named, bound.replace("name = \"Old\"", "name = \"Ranger\""));
    assert!(named.contains("# keep me\n[fog.default]"));
    let made = with_values(
        mine,
        &["tfl", "controls", "bindings"],
        &[("quit", "Q".into())],
    )
    .unwrap();
    assert!(made.starts_with(mine), "{made}");
    assert!(
        made.ends_with("\n[tfl.controls.bindings]\nquit = \"Q\"\n"),
        "{made}"
    );
    let vsync = with_values(mine, &["display"], &[("fps_cap", 144i64.into())]).unwrap();
    assert_eq!(
        vsync,
        mine.replace("[display]\n", "[display]\nfps_cap = 144\n")
    );
    assert!(with_values("x = = 1", &["display"], &[("ui_zoom", 100i64.into())]).is_err());

    let dir = scratch("write");
    let path = dir.join("mandrake.toml");
    set_values(&path, &["display"], &[("ui_zoom", 150i64.into())]).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.starts_with('#') && text.ends_with("[display]\nui_zoom = 150\n"),
        "{text}"
    );
    std::fs::write(&path, mine).unwrap();
    set_values(&path, &["display"], &[("ui_zoom", 125i64.into())]).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), mine);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_reinstalled_preset_keeps_the_net_table() {
    let shipped = "# preset\n[display]\nsampling = \"linear\"\n";
    let old = "[display]\nsampling = \"sharp\"\n[net]\nname = \"Ranger\"\n";
    let new = with_table_of(shipped, old, "net").unwrap();
    assert!(new.starts_with(shipped), "{new}");
    let net = crate::settings::parse_net_settings(&new, crate::settings::net_defaults()).unwrap();
    assert_eq!(net.name.0, b"Ranger");
    assert_eq!(with_table_of(shipped, "", "net").unwrap(), shipped);
}

#[test]
fn the_old_look_keys_are_converted() {
    use crate::args::{Fog, Lighting, TflExtras};
    let old = "# my setup\n[display]\nfog = \"on\" # Myth II's\n# TFL\n\
               tfl_fog = false\ntfl_lighting = true # lit\ntfl_detail_shadows = false\n\
               tfl_smoothing = false # tick by tick\ntfl_hover_frames = true\n\n\
               [interface]\ncontrol_bar = false # mine\n";
    let (new, moved) = with_new_look_keys(old).unwrap();
    assert_eq!(
        new,
        "# my setup\n[display]\nfog = \"on\" # Myth II's\n# TFL\n\
         lighting = true # lit\ndetail_shadows = false\n\n\
         [display.tfl]\nsmoothing = false # tick by tick\nhover_frames = true\n\n\
         [interface]\ncontrol_bar = false # mine\n"
    );
    assert_eq!(
        moved,
        vec![
            ("tfl_fog", None),
            ("tfl_lighting", Some("[display] lighting".to_owned())),
            (
                "tfl_detail_shadows",
                Some("[display] detail_shadows".to_owned())
            ),
            ("tfl_smoothing", Some("[display.tfl] smoothing".to_owned())),
            (
                "tfl_hover_frames",
                Some("[display.tfl] hover_frames".to_owned())
            ),
        ]
    );
    assert!(with_new_look_keys(&new).is_none(), "once");
    let (new, _) = with_new_look_keys(
        "[display.tfl]\nhover_frames = false\n[display]\ntfl_smoothing = true\ntfl_hover_frames = true",
    )
    .unwrap();
    assert_eq!(
        new,
        "[display.tfl]\nsmoothing = true\nhover_frames = false\n[display]\n"
    );
    let (new, _) = with_new_look_keys("[display]\ntfl_smoothing = false\n").unwrap();
    assert_eq!(new, "[display]\n\n[display.tfl]\nsmoothing = false\n");
    let (new, linear) = with_new_look_keys(
        "[display]\nsampling = \"linear\"\ntfl_fog = false # none\ntfl_lighting = false\n",
    )
    .unwrap();
    assert_eq!(
        new,
        "[display]\nsampling = \"linear\"\nfog = \"engine\" # none\nlighting = false\n"
    );
    assert_eq!(linear[0].1.as_deref(), Some("[display] fog = \"engine\""));
    assert!(with_new_look_keys("[display]\nfog = true\n").is_none());
    assert!(with_new_look_keys("[net]\ntfl_fog = true\n").is_none());
    let notice = old_keys_notice(Path::new("/c/m.toml"), &moved, true);
    assert!(notice.starts_with("settings: /c/m.toml: old keys: tfl_fog is dropped"));
    assert!(notice.contains("tfl_smoothing is now [display.tfl] smoothing"));
    assert!(notice.ends_with("rewritten in place"));

    let dir = scratch("old-look");
    let path = dir.join("mandrake.toml");
    let conf = path.to_str().unwrap();
    std::fs::write(&path, old).unwrap();
    let args = parse_args(words(&["--conf", conf, "--headless", "--game", "tfl"])).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
    assert_eq!(args.fog, Some(Fog::On));
    assert_eq!(args.lighting, Some(Lighting::On));
    assert!(!TflExtras::of(&args).detail_shadows);
    let _ = parse_args(words(&["--conf", conf, "--game", "tfl"])).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("# my setup\n") && text.contains("control_bar = false # mine"));
    assert!(!text.contains("tfl_"), "{text}");
    assert_eq!(crate::settings::load_tfl_smoothing(&path), Ok(Some(false)));
    assert_eq!(
        crate::settings::load_tfl_hover_frames(&path),
        Ok(Some(true))
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_window_keys_are_preset_keys() {
    use crate::app::fps_cap::FpsCap;
    use crate::args::{DetailTextures, TenBit, Vsync};
    let dir = scratch("window-keys");
    let path = dir.join("mandrake.toml");
    let conf = path.to_str().unwrap();
    let read = |text: &str, extra: &[&str]| {
        std::fs::write(&path, text).unwrap();
        let mut all = vec!["--conf", conf];
        all.extend_from_slice(extra);
        parse_args(words(&all)).unwrap()
    };
    let none = read("[display]\nui_zoom = 150\n", &[]);
    assert_eq!(
        (none.detail_textures, none.vsync, none.ten_bit, none.fps_cap),
        (None, None, None, None)
    );
    assert_eq!(crate::startup::vsync_wanted(&none), (false, "the default"));
    assert_eq!(crate::startup::ten_bit_wanted(&none), (true, "the default"));
    assert_eq!(
        crate::startup::fps_cap_wanted(&none),
        (FpsCap::Auto, "the default")
    );
    let file = read(
        "[display]\ndetail_textures = true\nhd_sprites = true\nvsync = \"on\"\nten_bit = false\nfps_cap = 144\n",
        &[],
    );
    assert_eq!(file.detail_textures, Some(DetailTextures::On));
    assert!(crate::startup::detail_textures_wanted(&file));
    assert_eq!(file.hd_sprites, Some(crate::args::HdSprites::On));
    assert!(crate::startup::hd_sprites_wanted(&file));
    assert_eq!(
        crate::startup::vsync_wanted(&file),
        (true, "the settings file")
    );
    assert_eq!(
        crate::startup::ten_bit_wanted(&file),
        (false, "the settings file")
    );
    assert_eq!(
        crate::startup::fps_cap_wanted(&file),
        (FpsCap::Fixed(144), "the settings file")
    );
    let headless = read("[display]\ndetail_textures = \"on\"\n", &["--headless"]);
    assert_eq!(headless.detail_textures, Some(DetailTextures::On));
    assert_eq!(
        parse_args(words(&["--headless"])).unwrap().detail_textures,
        None
    );
    let flags = read(
        "[display]\nvsync = true\nten_bit = \"off\"\nfps_cap = \"off\"\n",
        &["--vsync", "off", "--ten-bit", "on", "--fps-cap", "auto"],
    );
    assert_eq!(crate::startup::vsync_wanted(&flags), (false, "--vsync"));
    assert_eq!(crate::startup::ten_bit_wanted(&flags), (true, "--ten-bit"));
    assert_eq!(
        crate::startup::fps_cap_wanted(&flags),
        (FpsCap::Auto, "--fps-cap")
    );
    for (text, cap) in [
        ("\"auto\"", FpsCap::Auto),
        ("\"off\"", FpsCap::Off),
        ("0", FpsCap::Off),
        ("\"144\"", FpsCap::Fixed(144)),
    ] {
        let a = read(&format!("[display]\nfps_cap = {text}\n"), &[]);
        assert_eq!(a.fps_cap, Some(cap), "{text}");
    }
    let off = read(
        "[display]\ndetail_textures = \"off\"\nvsync = false\nten_bit = \"on\"\n",
        &[],
    );
    assert_eq!(
        (off.detail_textures, off.vsync, off.ten_bit),
        (
            Some(DetailTextures::Off),
            Some(Vsync::Off),
            Some(TenBit::On)
        )
    );
    for bad in [
        "detail_textures = 1",
        "detail_textures = \"yes\"",
        "vsync = 1",
        "ten_bit = 10",
        "fps_cap = -5",
        "fps_cap = true",
        "fps_cap = \"fast\"",
    ] {
        let a = read(&format!("[display]\n{bad}\nfog = \"off\"\n"), &[]);
        assert_eq!(
            (a.detail_textures, a.vsync, a.ten_bit, a.fps_cap),
            (None, None, None, None),
            "{bad}"
        );
        assert_eq!(a.fog, Some(crate::args::Fog::Off), "{bad}");
    }
    std::fs::write(&path, "[display]\nvsync = true\n").unwrap();
    crate::settings::save_ui_zoom(&path, 200).unwrap();
    let kept = parse_args(words(&["--conf", conf])).unwrap();
    assert_eq!(kept.vsync, Some(Vsync::On));

    use crate::args::HdrMode;
    assert_eq!(
        crate::startup::hdr_wanted(&none),
        (HdrMode::Auto, "the default")
    );
    for (text, mode) in [
        ("\"auto\"", HdrMode::Auto),
        ("\"on\"", HdrMode::On),
        ("\"off\"", HdrMode::Off),
        ("true", HdrMode::On),
        ("false", HdrMode::Off),
    ] {
        let a = read(&format!("[display]\nhdr = {text}\n"), &[]);
        assert_eq!(
            crate::startup::hdr_wanted(&a),
            (mode, "the settings file"),
            "{text}"
        );
    }
    let hdr_flag = read("[display]\nhdr = \"off\"\n", &["--hdr", "on"]);
    assert_eq!(
        crate::startup::hdr_wanted(&hdr_flag),
        (HdrMode::On, "--hdr")
    );
    let hdr_bad = read("[display]\nhdr = \"sdr\"\nfog = \"off\"\n", &[]);
    assert_eq!(hdr_bad.hdr, None);
    assert_eq!(hdr_bad.fog, Some(crate::args::Fog::Off));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn resolution_scale_toml_preset_key_parses_and_cli_wins() {
    let dir = scratch("resolution-scale");
    let path = dir.join("mandrake.toml");
    let conf = path.to_str().unwrap();
    let read = |text: &str, extra: &[&str]| {
        std::fs::write(&path, text).unwrap();
        let mut all = vec!["--conf", conf];
        all.extend_from_slice(extra);
        parse_args(words(&all)).unwrap()
    };
    assert!((read("[display]\n", &[]).resolution_scale - 1.0).abs() < 1e-6);
    for (raw, expected) in [
        ("100", 1.0),
        ("75", 0.75),
        ("\"50%\"", 0.5),
        ("0.5", 0.5),
        ("\"150%\"", 1.5),
        ("200", 2.0),
        ("2.0", 2.0),
        ("\"native\"", 1.0),
    ] {
        let a = read(&format!("[display]\nresolution_scale = {raw}\n"), &[]);
        assert!(
            (a.resolution_scale - expected).abs() < 1e-6,
            "{raw} -> {}",
            a.resolution_scale
        );
    }
    let cli = read(
        "[display]\nresolution_scale = 50\n",
        &["--resolution-scale", "150%"],
    );
    assert!((cli.resolution_scale - 1.5).abs() < 1e-6);
    let bad = read("[display]\nresolution_scale = 500\nfog = \"off\"\n", &[]);
    assert!((bad.resolution_scale - 1.0).abs() < 1e-6);
    assert_eq!(bad.fog, Some(crate::args::Fog::Off));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn sound_toml_keys_parse_and_cli_wins() {
    use crate::args::{ReverbMode, Sound3d};
    let dir = scratch("sound-conf");
    let path = dir.join("mandrake.toml");
    let conf = path.to_str().unwrap();
    let read = |text: &str, extra: &[&str]| {
        std::fs::write(&path, text).unwrap();
        let mut all = vec!["--conf", conf];
        all.extend_from_slice(extra);
        parse_args(words(&all)).unwrap()
    };

    let empty = read("[sound]\n", &[]);
    assert_eq!(empty.sound_3d, None);
    assert_eq!(empty.reverb, None);
    assert!(empty.sound_3d_enabled());
    assert_eq!(empty.reverb_mode(), ReverbMode::Auto);

    for (raw, expected) in [
        ("true", Sound3d::On),
        ("false", Sound3d::Off),
        ("\"on\"", Sound3d::On),
        ("\"off\"", Sound3d::Off),
        ("\"true\"", Sound3d::On),
        ("\"false\"", Sound3d::Off),
    ] {
        let a = read(&format!("[sound]\nsound_3d = {raw}\n"), &[]);
        assert_eq!(a.sound_3d, Some(expected), "{raw}");
    }

    for (raw, expected) in [
        ("\"auto\"", ReverbMode::Auto),
        ("\"on\"", ReverbMode::On),
        ("\"off\"", ReverbMode::Off),
        ("true", ReverbMode::On),
        ("false", ReverbMode::Off),
    ] {
        let a = read(&format!("[sound]\nreverb = {raw}\n"), &[]);
        assert_eq!(a.reverb, Some(expected), "{raw}");
    }

    let cli = read(
        "[sound]\nsound_3d = false\nreverb = \"off\"\n",
        &["--3d-sound", "true", "--reverb", "on"],
    );
    assert_eq!(cli.sound_3d, Some(Sound3d::On));
    assert_eq!(cli.reverb, Some(ReverbMode::On));

    let partial = read(
        "[sound]\nsound_3d = false\nreverb = \"on\"\n",
        &["--reverb", "auto"],
    );
    assert_eq!(partial.sound_3d, Some(Sound3d::Off));
    assert_eq!(partial.reverb, Some(ReverbMode::Auto));

    let bad = read("[sound]\nsound_3d = 42\nreverb = \"cave\"\n", &[]);
    assert_eq!(bad.sound_3d, None);
    assert_eq!(bad.reverb, None);
    assert!(bad.sound_3d_enabled());
    assert_eq!(bad.reverb_mode(), ReverbMode::Auto);

    assert!(DEFAULT_CONF_TOML.contains("# sound_3d = true"));
    assert!(DEFAULT_CONF_TOML.contains("# reverb = \"auto\""));
    let shipped = read(DEFAULT_CONF_TOML, &[]);
    assert_eq!(shipped.sound_3d, None);
    assert_eq!(shipped.reverb, None);

    let mr = read(MODERNRETRO_CONF_TOML, &[]);
    assert_eq!(mr.sound_3d, Some(Sound3d::On));
    assert_eq!(mr.hrtf, Some(crate::args::HrtfMode::Off));
    assert!(!mr.hrtf_enabled());
    assert_eq!(mr.reverb, Some(ReverbMode::Auto));

    assert!(DEFAULT_CONF_TOML.contains("# hrtf = false"));
    let orig = read(include_str!("../../mandrake.original.toml"), &[]);
    assert_eq!(orig.hrtf, Some(crate::args::HrtfMode::Off));
    assert!(!orig.hrtf_enabled());

    for (raw, expected) in [
        ("true", crate::args::HrtfMode::On),
        ("false", crate::args::HrtfMode::Off),
        ("\"on\"", crate::args::HrtfMode::On),
        ("\"off\"", crate::args::HrtfMode::Off),
    ] {
        let a = read(&format!("[sound]\nhrtf = {raw}\n"), &[]);
        assert_eq!(a.hrtf, Some(expected), "{raw}");
        assert_eq!(a.hrtf_enabled(), expected == crate::args::HrtfMode::On);
    }

    let shorthand = read("[sound]\nhrtf = false\n", &["--3d-sound", "hrtf"]);
    assert!(shorthand.sound_3d_enabled());
    assert!(shorthand.hrtf_enabled());

    let cli_hrtf = read("[sound]\nhrtf = false\n", &["--hrtf"]);
    assert!(cli_hrtf.hrtf_enabled());

    let cli_hrtf_off = read("[sound]\nhrtf = true\n", &["--hrtf", "off"]);
    assert!(!cli_hrtf_off.hrtf_enabled());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn m3_ragdolls_toml_key_parses_and_cli_wins() {
    use crate::args::M3Ragdolls;
    let dir = scratch("m3-ragdolls-conf");
    let path = dir.join("mandrake.toml");
    let conf = path.to_str().unwrap();
    let read = |text: &str, extra: &[&str]| {
        std::fs::write(&path, text).unwrap();
        let mut all = vec!["--conf", conf];
        all.extend_from_slice(extra);
        parse_args(words(&all)).unwrap()
    };

    let empty = read("[display.m3]\n", &[]);
    assert_eq!(empty.m3_ragdolls, None);
    assert!(!empty.m3_ragdolls_enabled());

    for (raw, expected) in [
        ("true", M3Ragdolls::On),
        ("false", M3Ragdolls::Off),
        ("\"on\"", M3Ragdolls::On),
        ("\"off\"", M3Ragdolls::Off),
        ("\"true\"", M3Ragdolls::On),
        ("\"false\"", M3Ragdolls::Off),
    ] {
        let a = read(&format!("[display.m3]\nragdolls = {raw}\n"), &[]);
        assert_eq!(a.m3_ragdolls, Some(expected), "{raw}");
        assert_eq!(a.m3_ragdolls_enabled(), expected == M3Ragdolls::On, "{raw}");
    }

    let cli_bare = read("[display.m3]\nragdolls = false\n", &["--m3-ragdolls"]);
    assert_eq!(cli_bare.m3_ragdolls, Some(M3Ragdolls::On));
    assert!(cli_bare.m3_ragdolls_enabled());

    let cli_bare_with_other_conf = read(
        "[display]\nfog = \"off\"\n[display.m3]\nragdolls = false\n",
        &["--m3-ragdolls"],
    );
    assert_eq!(cli_bare_with_other_conf.m3_ragdolls, Some(M3Ragdolls::On));
    assert!(cli_bare_with_other_conf.m3_ragdolls_enabled());
    assert_eq!(cli_bare_with_other_conf.fog, Some(crate::args::Fog::Off));

    let cli_off = read("[display.m3]\nragdolls = true\n", &["--m3-ragdolls", "off"]);
    assert_eq!(cli_off.m3_ragdolls, Some(M3Ragdolls::Off));
    assert!(!cli_off.m3_ragdolls_enabled());

    let bad = read(
        "[display]\nfog = \"off\"\n[display.m3]\nragdolls = 42\n",
        &[],
    );
    assert_eq!(bad.m3_ragdolls, None);
    assert!(!bad.m3_ragdolls_enabled());
    assert_eq!(bad.fog, Some(crate::args::Fog::Off));

    assert!(DEFAULT_CONF_TOML.contains("[display.m3]"));
    assert!(DEFAULT_CONF_TOML.contains("# ragdolls = false"));
    let shipped = read(DEFAULT_CONF_TOML, &[]);
    assert_eq!(shipped.m3_ragdolls, None);
    assert!(!shipped.m3_ragdolls_enabled());

    let orig = read(include_str!("../../mandrake.original.toml"), &[]);
    assert_eq!(orig.m3_ragdolls, Some(M3Ragdolls::Off));
    assert!(!orig.m3_ragdolls_enabled());

    let mr = read(MODERNRETRO_CONF_TOML, &[]);
    assert_eq!(mr.m3_ragdolls, Some(M3Ragdolls::On));
    assert!(mr.m3_ragdolls_enabled());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn enhancement_packs_toml_preset_key_parses_and_cli_wins() {
    let dir = scratch("enhancement-packs-conf");
    let path = dir.join("mandrake.toml");
    let conf = path.to_str().unwrap();
    let read = |text: &str, extra: &[&str]| {
        std::fs::write(&path, text).unwrap();
        let mut all = vec!["--conf", conf, "--headless"];
        all.extend_from_slice(extra);
        parse_args(words(&all)).unwrap()
    };

    assert!(read("[display]\n", &[]).enhancement_packs.is_empty());
    assert!(
        read("[display]\nenhancement_packs = []\n", &[])
            .enhancement_packs
            .is_empty()
    );

    let list = read(
        "[display]\nenhancement_packs = [\"Might & Magic - Detail Textures\", \"Magma - HD Megapack 2of2\"]\n",
        &[],
    );
    assert_eq!(
        list.enhancement_packs,
        vec![
            "Might & Magic - Detail Textures",
            "Magma - HD Megapack 2of2",
        ]
    );

    let single = read(
        "[display]\nenhancement_packs = \"Magma - Detail Texture Megapack\"\n",
        &[],
    );
    assert_eq!(
        single.enhancement_packs,
        vec!["Magma - Detail Texture Megapack"]
    );

    let cli = read(
        "[display]\nenhancement_packs = [\"Pack A\"]\n",
        &["--enhancement-packs", "Pack B,Pack C"],
    );
    assert_eq!(cli.enhancement_packs, vec!["Pack B", "Pack C"]);

    let cli_single = read(
        "[display]\nenhancement_packs = [\"Pack A\"]\n",
        &["--enhancement-pack", "Pack B, v2"],
    );
    assert_eq!(
        cli_single.enhancement_pack_selection(),
        crate::args::EnhancementPackSelection::Explicit(vec!["Pack B, v2".to_owned()])
    );

    let cli_none = read(
        "[display]\nenhancement_packs = [\"Pack A\"]\n",
        &["--enhancement-pack", "none"],
    );
    assert_eq!(
        cli_none.enhancement_pack_selection(),
        crate::args::EnhancementPackSelection::None
    );

    let bad = read("[display]\nenhancement_packs = [123]\nfog = \"off\"\n", &[]);
    assert!(bad.enhancement_packs.is_empty());
    assert_eq!(bad.fog, Some(crate::args::Fog::Off));

    assert!(DEFAULT_CONF_TOML.contains("# enhancement_packs = []"));
    assert!(read(DEFAULT_CONF_TOML, &[]).enhancement_packs.is_empty());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fire_toml_preset_key_parses_and_cli_wins() {
    let dir = scratch("fire-conf");
    let path = dir.join("mandrake.toml");
    let conf = path.to_str().unwrap();
    let read = |text: &str, extra: &[&str]| {
        std::fs::write(&path, text).unwrap();
        let mut all = vec!["--conf", conf, "--headless"];
        all.extend_from_slice(extra);
        parse_args(words(&all)).unwrap()
    };

    assert_eq!(read("[display]\n", &[]).fire, None);
    assert_eq!(
        read("[display]\nfire = \"enhanced\"\n", &[]).fire,
        Some(crate::args::Fire::Enhanced)
    );
    assert_eq!(
        read("[display]\nfire = \"off\"\n", &[]).fire,
        Some(crate::args::Fire::Off)
    );
    assert_eq!(
        read("[display]\nfire = \"enhanced\"\n", &["--fire", "off"]).fire,
        Some(crate::args::Fire::Off)
    );
    assert_eq!(
        read("[display]\nfire = \"off\"\n", &["--fire", "enhanced"]).fire,
        Some(crate::args::Fire::Enhanced)
    );
    assert!(DEFAULT_CONF_TOML.contains("# fire = \"off\""));
    assert_eq!(read(DEFAULT_CONF_TOML, &[]).fire, None);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn ao_toml_preset_key_parses_and_cli_wins() {
    let dir = scratch("ao-conf");
    let path = dir.join("mandrake.toml");
    let conf = path.to_str().unwrap();
    let read = |text: &str, extra: &[&str]| {
        std::fs::write(&path, text).unwrap();
        let mut all = vec!["--conf", conf, "--headless"];
        all.extend_from_slice(extra);
        parse_args(words(&all)).unwrap()
    };

    assert_eq!(read("[display]\n", &[]).ao, None);
    assert_eq!(
        read("[display]\nao = \"off\"\n", &[]).ao,
        Some(crate::args::Ao::Off)
    );
    assert_eq!(
        read("[display]\nao = \"low\"\n", &[]).ao,
        Some(crate::args::Ao::Low)
    );
    assert_eq!(
        read("[display]\nao = \"high\"\n", &[]).ao,
        Some(crate::args::Ao::High)
    );
    assert_eq!(
        read("[display]\nao = \"high\"\n", &["--ao", "off"]).ao,
        Some(crate::args::Ao::Off)
    );
    assert_eq!(
        read("[display]\nao = \"off\"\n", &["--ao", "high"]).ao,
        Some(crate::args::Ao::High)
    );
    assert!(DEFAULT_CONF_TOML.contains("# ao = \"off\""));
    assert_eq!(read(DEFAULT_CONF_TOML, &[]).ao, None);
    assert_eq!(
        read(DEFAULT_CONF_TOML, &[]).ao_quality(),
        mandrake_render::AoQuality::Off
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn save_ui_zoom_persists_across_restarts_with_ui_scale_and_cli_still_wins() {
    use crate::ui_scale::UiScaleMode;
    let dir = scratch("ui-zoom-persist");
    let path = dir.join("mandrake.toml");
    let conf = path.to_str().unwrap();

    for initial in [
        MODERNRETRO_CONF_TOML.to_owned(),
        "# user note\n[display]\nui_scale = \"native\" # keep\nvsync = true\n".to_owned(),
        "# user note\n[display]\nui_scale = \"768p\" # keep\nvsync = true\n".to_owned(),
    ] {
        std::fs::write(&path, &initial).unwrap();
        crate::settings::save_ui_zoom(&path, 150).unwrap();
        let reparsed = parse_args(words(&["--conf", conf, "--headless"])).unwrap();
        assert_eq!(reparsed.ui_scale, Some(UiScaleMode::Zoom(150)));
        assert_eq!(crate::settings::load_ui_zoom(&path), Ok(Some(150)));

        let cli = parse_args(words(&["--conf", conf, "--headless", "--ui-scale", "300"])).unwrap();
        assert_eq!(cli.ui_scale, Some(UiScaleMode::Zoom(300)));

        let cli_native = parse_args(words(&[
            "--conf",
            conf,
            "--headless",
            "--ui-scale",
            "native",
        ]))
        .unwrap();
        assert_eq!(cli_native.ui_scale, Some(UiScaleMode::Native));

        crate::settings::save_ui_zoom(&path, 100).unwrap();
        let reparsed_100 = parse_args(words(&["--conf", conf, "--headless"])).unwrap();
        assert_eq!(reparsed_100.ui_scale, Some(UiScaleMode::Native));
        assert_eq!(crate::settings::load_ui_zoom(&path), Ok(Some(100)));
    }

    std::fs::write(&path, "[display]\nvsync = true\n").unwrap();
    crate::settings::save_ui_zoom(&path, 175).unwrap();
    let without_scale = parse_args(words(&["--conf", conf, "--headless"])).unwrap();
    assert_eq!(without_scale.ui_scale, None);
    assert_eq!(crate::settings::load_ui_zoom(&path), Ok(Some(175)));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn experimental_m3_maps_defaults_false_and_cli_overrides_conf() {
    let dir = scratch("exp-m3-maps");
    let path = dir.join("mandrake.toml");
    let conf = path.to_str().unwrap();

    assert!(DEFAULT_CONF_TOML.contains("[experimental]"));
    assert!(DEFAULT_CONF_TOML.contains("# m3_maps_in_myth2 = false"));

    let bare = parse_args(words(&["--headless"])).unwrap();
    assert!(!bare.experimental_m3_maps);
    assert!(!bare.experimental_m3_maps_enabled());
    assert!(bare.m3_map.is_none());

    std::fs::write(&path, DEFAULT_CONF_TOML).unwrap();
    let shipped = parse_args(words(&["--conf", conf, "--headless"])).unwrap();
    assert!(!shipped.experimental_m3_maps);
    assert!(!shipped.experimental_m3_maps_enabled());

    std::fs::write(&path, "[experimental]\nm3_maps_in_myth2 = true\n").unwrap();
    let from_conf = parse_args(words(&["--conf", conf, "--headless"])).unwrap();
    assert!(from_conf.experimental_m3_maps);
    assert!(from_conf.experimental_m3_maps_enabled());

    std::fs::write(&path, "[experimental]\nm3_maps_in_myth2 = false\n").unwrap();
    let cli_override = parse_args(words(&[
        "--conf",
        conf,
        "--headless",
        "--experimental-m3-maps",
    ]))
    .unwrap();
    assert!(cli_override.experimental_m3_maps);
    assert!(cli_override.experimental_m3_maps_enabled());

    let direct_map = parse_args(words(&["--conf", conf, "--m3-map", "10ph"])).unwrap();
    assert_eq!(direct_map.m3_map.as_deref(), Some("10ph"));
    assert!(direct_map.experimental_m3_maps_enabled());
    assert!(!crate::args::wants_menu(&direct_map));
    assert!(crate::args::records_direct_game(&direct_map));

    let import_cli = parse_args(words(&["--import-m3-mp-assets", "/tmp/m3"])).unwrap();
    assert!(import_cli.is_headless());
    assert_eq!(
        import_cli.import_m3_mp_assets.as_deref(),
        Some(Path::new("/tmp/m3"))
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn async_streaming_toml_preset_keys_parse_and_cli_wins() {
    let dir = scratch("streaming-conf");
    let path = dir.join("mandrake.toml");
    let conf = path.to_str().unwrap();
    let read = |text: &str, extra: &[&str]| {
        std::fs::write(&path, text).unwrap();
        let mut all = vec!["--conf", conf, "--headless"];
        all.extend_from_slice(extra);
        parse_args(words(&all)).unwrap()
    };

    assert!(DEFAULT_CONF_TOML.contains("# async_streaming = true"));
    assert!(DEFAULT_CONF_TOML.contains("# stream_budget_mb = 4.0"));
    assert!(read(DEFAULT_CONF_TOML, &[]).async_streaming_enabled());
    assert!((read(DEFAULT_CONF_TOML, &[]).stream_budget_mb_value() - 4.0).abs() < 1e-6);

    let mr = read(MODERNRETRO_CONF_TOML, &[]);
    assert_eq!(mr.async_streaming, Some(crate::args::AsyncStreaming::On));
    assert_eq!(mr.stream_budget_mb, Some(4.0));

    let orig = read(include_str!("../../mandrake.original.toml"), &[]);
    assert_eq!(orig.async_streaming, Some(crate::args::AsyncStreaming::On));
    assert_eq!(orig.stream_budget_mb, Some(4.0));

    let off = read(
        "[display]\nasync_streaming = false\nstream_budget_mb = 8.0\n",
        &[],
    );
    assert!(!off.async_streaming_enabled());
    assert!((off.stream_budget_mb_value() - 8.0).abs() < 1e-6);

    let cli_wins = read(
        "[display]\nasync_streaming = false\nstream_budget_mb = 8.0\n",
        &["--async-streaming", "on", "--stream-budget-mb", "16.0"],
    );
    assert!(cli_wins.async_streaming_enabled());
    assert!((cli_wins.stream_budget_mb_value() - 16.0).abs() < 1e-6);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn plugins_toml_and_cli_overrides_survive_display_reparse() {
    let dir = scratch("plugins-conf");
    let path = dir.join("mandrake.toml");
    std::fs::write(
        &path,
        "[display]\nui_filter = \"sharp\"\n\n[plugins]\nauto_fetch = false\n\
         registry_url = \"https://tain.totalcodex.net/plugins.json\"\n\
         allowed_hosts = [\"tain.totalcodex.net\", \"github.com\"]\n",
    )
    .unwrap();
    let conf = path.to_str().unwrap();

    let from_file = parse_args(words(&["--conf", conf, "--headless"])).unwrap();
    assert!(!from_file.plugins_settings.auto_fetch);
    assert!(!from_file.plugins_settings.allow_peer_uploads);
    assert_eq!(
        from_file.plugins_settings.registry_url,
        "https://tain.totalcodex.net/plugins.json"
    );
    assert_eq!(
        from_file.plugins_settings.allowed_hosts,
        vec!["tain.totalcodex.net", "github.com"]
    );

    let from_cli = parse_args(words(&[
        "--conf",
        conf,
        "--headless",
        "--plugin-auto-fetch",
        "on",
        "--allow-peer-plugin-uploads",
        "--plugin-registry",
        "https://github.com/example/curated.json",
    ]))
    .unwrap();
    assert!(from_cli.plugins_settings.auto_fetch);
    assert!(from_cli.plugins_settings.allow_peer_uploads);
    assert_eq!(
        from_cli.plugins_settings.registry_url,
        "https://github.com/example/curated.json"
    );
    assert_eq!(
        from_cli.plugins_settings.allowed_hosts,
        vec!["tain.totalcodex.net", "github.com"]
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn plugins_settings_fall_back_to_mandrake_toml_for_shipped_and_custom_presets() {
    let dir = scratch("plugins-preset-fallback");
    let main_conf = dir.join("mandrake.toml");
    std::fs::write(
        &main_conf,
        "[plugins]\nauto_fetch = false\nallow_peer_uploads = true\n\
         registry_url = \"https://github.com/example/registry.json\"\n",
    )
    .unwrap();

    let shipped_dir = dir.join("shipped");
    std::fs::create_dir_all(&shipped_dir).unwrap();
    let shipped_conf = shipped_dir.join("mandrake.modernretro.toml");
    std::fs::write(&shipped_conf, MODERNRETRO_CONF_TOML).unwrap();

    let custom_conf = dir.join("mandrake.custom.toml");
    std::fs::write(&custom_conf, "[display]\nsampling = \"sharp\"\n").unwrap();

    assert_eq!(
        crate::conf::plugins_settings_path(Some(&shipped_conf)),
        Some(main_conf.clone())
    );
    assert_eq!(
        crate::conf::plugins_settings_path(Some(&custom_conf)),
        Some(main_conf.clone())
    );

    for preset in [&shipped_conf, &custom_conf] {
        let parsed = parse_args(words(&["--conf", preset.to_str().unwrap(), "--headless"]))
            .expect("parse preset with fallback [plugins]");
        assert!(!parsed.plugins_settings.auto_fetch);
        assert!(parsed.plugins_settings.allow_peer_uploads);
        assert_eq!(
            parsed.plugins_settings.registry_url,
            "https://github.com/example/registry.json"
        );
    }

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn game_data_dirs_fall_back_to_sibling_mandrake_toml_without_inheriting_game() {
    let dir = scratch("game-dirs-preset-fallback");
    let abs_tfl = dir.join("abs-tfl");
    let custom_myth2 = dir.join("custom-myth2");
    let toml_str = |p: &Path| {
        p.to_str()
            .unwrap()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    };
    let abs_tfl_toml = toml_str(&abs_tfl);
    let custom_myth2_toml = toml_str(&custom_myth2);
    let main_conf = dir.join("mandrake.toml");
    std::fs::write(
        &main_conf,
        format!(
            "[game]\ngame = \"myth3\"\nmyth2_data = \"rel-myth2\"\n\
             tfl_data = \"{abs_tfl_toml}\"\nmyth3_data = \"rel-myth3\"\n"
        ),
    )
    .unwrap();

    let shipped_dir = dir.join("shipped");
    std::fs::create_dir_all(&shipped_dir).unwrap();
    let shipped_conf = shipped_dir.join("mandrake.modernretro.toml");
    std::fs::write(&shipped_conf, "[display]\nsampling = \"sharp\"\n").unwrap();

    let custom_conf = dir.join("mandrake.custom.toml");
    std::fs::write(
        &custom_conf,
        format!(
            "[game]\nmyth2_data = \"{custom_myth2_toml}\"\n\n[display]\nsampling = \"sharp\"\n"
        ),
    )
    .unwrap();

    let shipped_text = std::fs::read_to_string(&shipped_conf).unwrap();
    let (shipped_game, shipped_problems) = parse_game_with_fallback(&shipped_conf, &shipped_text);
    assert!(shipped_problems.is_empty(), "{shipped_problems:?}");
    assert_eq!(shipped_game.game, None);
    assert_eq!(shipped_game.myth2_data, Some(dir.join("rel-myth2")));
    assert_eq!(shipped_game.tfl_data, Some(abs_tfl.clone()));
    assert_eq!(shipped_game.myth3_data, Some(dir.join("rel-myth3")));

    let custom_text = std::fs::read_to_string(&custom_conf).unwrap();
    let (custom_game, custom_problems) = parse_game_with_fallback(&custom_conf, &custom_text);
    assert!(custom_problems.is_empty(), "{custom_problems:?}");
    assert_eq!(custom_game.game, None);
    assert_eq!(custom_game.myth2_data, Some(custom_myth2));
    assert_eq!(custom_game.tfl_data, Some(abs_tfl));
    assert_eq!(custom_game.myth3_data, Some(dir.join("rel-myth3")));

    let parsed = parse_args(words(&[
        "--conf",
        shipped_conf.to_str().unwrap(),
        "--headless",
    ]))
    .expect("parse shipped preset with fallback [game]");
    assert_eq!(parsed.game, None);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn open_url_rejects_extra_cli_flags_to_prevent_quote_breakout() {
    let ok = parse_args(words(&[
        "--open-url",
        "mandrake://join/play.example.com/dwarves42",
    ]))
    .expect("valid sole --open-url");
    assert_eq!(
        ok.open_url.as_deref(),
        Some("mandrake://join/play.example.com/dwarves42")
    );

    let ok_eq = parse_args(words(&[
        "--open-url=mandrake://join/play.example.com/dwarves42",
    ]))
    .expect("valid sole --open-url=...");
    assert_eq!(
        ok_eq.open_url.as_deref(),
        Some("mandrake://join/play.example.com/dwarves42")
    );

    for injected in [
        &[
            "--open-url",
            "mandrake://join/play.example.com/dwarves42",
            "--write-default-conf",
            "/tmp/evil.toml",
        ][..],
        &[
            "--open-url",
            "mandrake://join/play.example.com/dwarves42",
            "--allow-insecure-invite-http",
        ][..],
        &[
            "--open-url=mandrake://join/play.example.com/dwarves42",
            "--headless",
        ][..],
    ] {
        assert!(
            parse_args(words(injected)).is_err(),
            "expected rejection for {injected:?}"
        );
    }
}
