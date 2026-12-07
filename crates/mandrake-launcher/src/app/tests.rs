use super::*;

#[test]
fn menu_art_options_deduplicates_800x600_and_preserves_missing_selection() {
    let installed = vec![
        "Expansive Interface 1024x768".to_owned(),
        mandrake_tag::tag_files::INTERFACE_800X600.to_owned(),
        "Zeta HUD".to_owned(),
    ];

    let opts = menu_art_options(&installed, &MenuArtPref::Art800x600);
    assert_eq!(
        opts,
        vec![
            MenuArtPref::Art800x600,
            MenuArtPref::Stock,
            MenuArtPref::Plugin("Expansive Interface 1024x768".to_owned()),
            MenuArtPref::Plugin("Zeta HUD".to_owned()),
        ]
    );

    let missing = MenuArtPref::Plugin("Uninstalled Interface".to_owned());
    let opts = menu_art_options(&installed, &missing);
    assert_eq!(opts.last(), Some(&missing));
}

#[test]
fn cli_theme_override_applies_without_clobbering_saved_preference() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-theme-override-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let saved = LauncherState {
        theme: LauncherTheme::Dark,
        ..LauncherState::default()
    };
    saved.save(&dir).expect("save dark theme");

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);

    let mut app = LauncherApp::new(dir.clone(), None, Some(LauncherTheme::Light));
    app.apply_active_theme(&ctx);
    assert_eq!(app.active_theme, LauncherTheme::Light);
    assert_eq!(app.state.theme, LauncherTheme::Dark);
    assert_eq!(ctx.theme(), egui::Theme::Light);

    app.save_launcher_state();
    assert_eq!(LauncherState::load(&dir).theme, LauncherTheme::Dark);

    app.select_theme(&ctx, LauncherTheme::Light);
    assert_eq!(app.active_theme, LauncherTheme::Light);
    assert_eq!(app.state.theme, LauncherTheme::Light);
    assert_eq!(LauncherState::load(&dir).theme, LauncherTheme::Light);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn launch_preview_reflects_saved_plugin_profiles_for_each_game() {
    use mandrake_conf::plugins::{AddonChoice, EnhancementMode, PluginProfilesConfig};

    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-plugin-preview-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let mut cfg = PluginProfilesConfig::default();
    cfg.active_myth2_mut().formation_addon = AddonChoice::Stock;
    cfg.active_myth2_mut().disabled_plugins = vec!["HiddenMod".to_owned()];
    cfg.active_tfl_mut().enhancement_mode = EnhancementMode::Custom;
    cfg.active_tfl_mut().enhancement_packs = vec!["TFL Detail".to_owned()];
    cfg.active_myth3_mut().plugins = vec!["wolf.tag".to_owned()];
    cfg.active_myth3_mut().local_overrides = true;
    cfg.save_to_config_dir(&dir).expect("save plugins.toml");

    let mut app = LauncherApp::new(dir.clone(), None, None);

    app.state.game = Game::Myth2;
    let m2_preview = app.launch_preview_result().expect("m2 preview");
    assert!(m2_preview.contains("--formation-addon stock"));
    assert!(m2_preview.contains("--disabled-plugins HiddenMod"));

    app.state.game = Game::Tfl;
    let tfl_preview = app.launch_preview_result().expect("tfl preview");
    assert!(tfl_preview.contains("--enhancement-pack \"TFL Detail\""));

    app.state.game = Game::Myth3;
    let m3_preview = app.launch_preview_result().expect("m3 preview");
    assert!(m3_preview.contains("--plugin wolf.tag"));
    assert!(m3_preview.contains("--m3-local"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn can_play_blocks_only_tfl_while_tfl_sprite_cache_job_is_active() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-tfl-cache-guard-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let m2_dir = dir.join("myth2");
    let tfl_dir = dir.join("tfl");
    let m3_dir = dir.join("myth3");

    let mut dng2 = vec![0u8; 128];
    dng2[0..2].copy_from_slice(&2u16.to_be_bytes());
    dng2[124..128].copy_from_slice(b"dng2");

    let mut gor = vec![0u8; 0x80];
    gor[0x00..0x02].copy_from_slice(&1u16.to_be_bytes());
    gor[0x02..0x04].copy_from_slice(&1u16.to_be_bytes());
    gor[0x28..0x2c].copy_from_slice(&0x80u32.to_be_bytes());
    gor[0x2c..0x2e].copy_from_slice(&1u16.to_be_bytes());
    gor[0x2e..0x30].copy_from_slice(&64u16.to_be_bytes());
    let mut tag_hdr = vec![0u8; 64];
    tag_hdr[0x20..0x24].copy_from_slice(b"mesh");
    tag_hdr[0x24..0x28].copy_from_slice(b"00tm");
    tag_hdr[0x30..0x34].copy_from_slice(&0x80u32.to_be_bytes());
    tag_hdr[0x3c..0x40].copy_from_slice(b"myth");
    gor.extend_from_slice(&tag_hdr);

    std::fs::create_dir_all(m2_dir.join("tags")).expect("create m2 tags");
    std::fs::write(m2_dir.join("tags/small install"), &dng2).expect("write m2 tag");
    std::fs::create_dir_all(tfl_dir.join("tags")).expect("create tfl tags");
    std::fs::write(tfl_dir.join("tags/TAGS.GOR"), &gor).expect("write tfl tag");
    std::fs::create_dir_all(m3_dir.join("tags")).expect("create m3 tags");
    std::fs::write(m3_dir.join("tags/small.tag"), &dng2).expect("write m3 tag");

    let mut app = LauncherApp::new(dir.clone(), None, None);
    app.folders
        .set_dir(&dir, Game::Myth2, &m2_dir)
        .expect("set m2 dir");
    app.folders
        .set_dir(&dir, Game::Tfl, &tfl_dir)
        .expect("set tfl dir");
    app.folders
        .set_dir(&dir, Game::Myth3, &m3_dir)
        .expect("set m3 dir");

    app.state.game = Game::Tfl;
    assert!(app.can_play().is_ok());

    app.tfl_sprite_cache
        .set_busy_for_test(TflCacheJobKind::Build);
    let err = app.can_play().expect_err("TFL blocked during cache build");
    assert!(err.contains("TFL sprite cache"));

    app.state.game = Game::Myth2;
    assert!(app.can_play().is_ok());

    app.state.game = Game::Myth3;
    assert!(app.can_play().is_ok());

    let _ = std::fs::remove_dir_all(&dir);
}
