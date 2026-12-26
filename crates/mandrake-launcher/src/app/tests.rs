use super::*;

fn write_required_myth2_patches(m2_dir: &Path, dng2: &[u8]) {
    let plugins = m2_dir.join("plugins");
    std::fs::create_dir_all(&plugins).expect("create m2 plugins");
    for patch in mandrake_tag::tag_files::REQUIRED_PATCHES {
        std::fs::write(plugins.join(patch), dng2).expect("write m2 patch");
    }
}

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

    let mut app = LauncherApp::new(dir.clone(), None, Some(LauncherTheme::Light), None);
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
    cfg.active_myth2_mut().local_overrides = false;
    cfg.active_tfl_mut().external_plugin = Some("Fallen Campaign.gor".to_owned());
    cfg.active_tfl_mut().enhancement_mode = EnhancementMode::Custom;
    cfg.active_tfl_mut().enhancement_packs = vec!["TFL Detail".to_owned()];
    cfg.active_myth3_mut().plugins = vec!["wolf.tag".to_owned()];
    cfg.active_myth3_mut().local_overrides = false;
    cfg.save_to_config_dir(&dir).expect("save plugins.toml");

    let mut app = LauncherApp::new(dir.clone(), None, None, None);

    app.state.game = Game::Myth2;
    let m2_preview = app.launch_preview_result().expect("m2 preview");
    assert!(m2_preview.contains("--formation-addon stock"));
    assert!(m2_preview.contains("--disabled-plugins HiddenMod"));
    assert!(m2_preview.contains("--no-local"));

    app.state.game = Game::Tfl;
    let tfl_preview = app.launch_preview_result().expect("tfl preview");
    assert!(tfl_preview.contains("--tfl-plugin \"Fallen Campaign.gor\""));
    assert!(tfl_preview.contains("--enhancement-pack \"TFL Detail\""));
    let tfl_plugin_args = cfg.active_cli_args(Game::Tfl);
    let tfl_cmd = build_launch_command(&LaunchSpec {
        binary: Path::new("/usr/bin/mandrake"),
        game: Game::Tfl,
        game_dir: Path::new("/games/tfl"),
        conf_path: Path::new("/cfg/mandrake.toml"),
        plugin_args: &tfl_plugin_args,
        extra_args: "",
        session_args: &[],
        experimental_m3_maps: false,
        myth2_dir: None,
        myth3_dir: None,
    })
    .expect("build TFL launch command");
    let tfl_argv: Vec<String> = tfl_cmd
        .args
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    assert!(
        tfl_argv
            .windows(2)
            .any(|w| w == ["--tfl-plugin", "Fallen Campaign.gor"]),
        "expected --tfl-plugin in {tfl_argv:?}"
    );

    app.state.game = Game::Myth3;
    let m3_preview = app.launch_preview_result().expect("m3 preview");
    assert!(m3_preview.contains("--plugin wolf.tag"));
    assert!(m3_preview.contains("--no-local"));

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
    write_required_myth2_patches(&m2_dir, &dng2);
    std::fs::create_dir_all(tfl_dir.join("tags")).expect("create tfl tags");
    std::fs::write(tfl_dir.join("tags/TAGS.GOR"), &gor).expect("write tfl tag");
    std::fs::create_dir_all(m3_dir.join("tags")).expect("create m3 tags");
    std::fs::write(m3_dir.join("tags/small.tag"), &dng2).expect("write m3 tag");

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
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

#[test]
fn night_brightness_launcher_controls_step_clamp_reset_and_persist() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-night-brightness-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    assert_eq!(app.prefs.night_brightness, NIGHT_BRIGHTNESS_DEFAULT);
    assert!(!app.shipped_modified);

    assert!(app.adjust_night_brightness(NIGHT_BRIGHTNESS_STEP));
    assert_eq!(app.prefs.night_brightness, 10);
    assert!(app.shipped_modified);

    assert!(app.adjust_night_brightness(200));
    assert_eq!(app.prefs.night_brightness, NIGHT_BRIGHTNESS_MAX);
    assert!(!app.adjust_night_brightness(NIGHT_BRIGHTNESS_STEP));

    assert!(app.adjust_night_brightness(-300));
    assert_eq!(app.prefs.night_brightness, NIGHT_BRIGHTNESS_MIN);
    assert!(!app.adjust_night_brightness(-NIGHT_BRIGHTNESS_STEP));

    assert!(app.reset_night_brightness());
    assert_eq!(app.prefs.night_brightness, NIGHT_BRIGHTNESS_DEFAULT);
    assert!(!app.reset_night_brightness());

    app.store
        .clone_preset(
            &PresetId::Shipped(ShippedPreset::ModernRetro),
            "NightTest",
            None,
            None,
            None,
        )
        .expect("clone preset");
    app.select_preset(PresetId::Custom("NightTest".to_owned()));
    assert_eq!(app.prefs.night_brightness, 0);

    assert!(app.adjust_night_brightness(30));
    assert_eq!(app.prefs.night_brightness, 30);
    let reloaded = app
        .store
        .load(&PresetId::Custom("NightTest".to_owned()))
        .expect("reload custom");
    assert_eq!(reloaded.preferences.night_brightness, 30);

    app.select_preset(PresetId::Shipped(ShippedPreset::Original));
    assert_eq!(app.prefs.night_brightness, 0);

    let _ = std::fs::remove_dir_all(&dir);
}

fn sample_release_info() -> ReleaseInfo {
    use crate::updater::{ArchiveFormat, ReleaseAsset, SemVer};
    ReleaseInfo {
        tag_name: "v0.2.0".to_owned(),
        version: SemVer::parse("v0.2.0").expect("valid semver"),
        html_url: "https://github.com/bbeazley/mandrake/releases/tag/v0.2.0".to_owned(),
        body: "## Highlights\n- Self-updating launcher\n- Bug fixes".to_owned(),
        asset: Some(ReleaseAsset {
            name: "mandrake-v0.2.0-linux-x86_64.tar.gz".to_owned(),
            download_url:
                "https://github.com/bbeazley/mandrake/releases/download/v0.2.0/mandrake-v0.2.0-linux-x86_64.tar.gz"
                    .to_owned(),
            size: 18 * 1024 * 1024,
        }),
        archive_format: Some(ArchiveFormat::TarGz),
        checksums_asset: Some(ReleaseAsset {
            name: "SHA256SUMS.txt".to_owned(),
            download_url:
                "https://github.com/bbeazley/mandrake/releases/download/v0.2.0/SHA256SUMS.txt"
                    .to_owned(),
            size: 512,
        }),
    }
}

#[test]
fn update_modal_state_transitions_and_play_and_running_guards() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-update-modal-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let m2_dir = dir.join("myth2");
    let mut dng2 = vec![0u8; 128];
    dng2[0..2].copy_from_slice(&2u16.to_be_bytes());
    dng2[124..128].copy_from_slice(b"dng2");
    std::fs::create_dir_all(m2_dir.join("tags")).expect("create m2 tags");
    std::fs::write(m2_dir.join("tags/small install"), &dng2).expect("write m2 tag");
    write_required_myth2_patches(&m2_dir, &dng2);

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    app.folders
        .set_dir(&dir, Game::Myth2, &m2_dir)
        .expect("set m2 dir");
    assert!(app.update_modal.is_none());
    assert!(app.can_play().is_ok());

    let release = sample_release_info();
    let loc = InstallLocation {
        install_root: dir.join("install"),
        launcher_exe: dir.join("install/mandrake-launcher"),
        is_macos_bundle: false,
    };

    app.update_modal = Some(UpdateModalState {
        phase: UpdatePhase::Checking,
        target: ReleaseTarget {
            os: "linux",
            arch: "x86_64",
        },
        open: true,
    });

    app.apply_update_event(UpdateWorkerEvent::CheckCompleted(Ok(Box::new(
        UpdateCheckOutcome {
            release: release.clone(),
            is_newer: false,
            install_check: None,
        },
    ))));
    assert!(matches!(
        app.update_modal.as_ref().map(|m| &m.phase),
        Some(UpdatePhase::UpToDate { .. })
    ));

    app.apply_update_event(UpdateWorkerEvent::CheckCompleted(Ok(Box::new(
        UpdateCheckOutcome {
            release: release.clone(),
            is_newer: true,
            install_check: Some(Ok(loc.clone())),
        },
    ))));
    assert!(matches!(
        app.update_modal.as_ref().map(|m| &m.phase),
        Some(UpdatePhase::Available {
            install_check: Ok(_),
            ..
        })
    ));

    let (_tx_game, rx_game) = mpsc::channel();
    app.running_rx = Some(rx_game);
    app.start_update_install(None);
    assert!(
        matches!(
            app.update_modal.as_ref().map(|m| &m.phase),
            Some(UpdatePhase::Available { .. })
        ),
        "install must not start while a game session is running"
    );
    app.running_rx = None;

    app.apply_update_event(UpdateWorkerEvent::DownloadProgress {
        downloaded: 4 * 1024 * 1024,
        total: Some(18 * 1024 * 1024),
    });
    assert!(app.is_update_installing());
    assert!(
        app.can_play()
            .expect_err("play must be blocked during update download")
            .contains("update")
    );

    app.apply_update_event(UpdateWorkerEvent::Verifying);
    assert!(matches!(
        app.update_modal.as_ref().map(|m| &m.phase),
        Some(UpdatePhase::Verifying { .. })
    ));
    assert!(app.is_update_installing());

    app.apply_update_event(UpdateWorkerEvent::Installing);
    assert!(matches!(
        app.update_modal.as_ref().map(|m| &m.phase),
        Some(UpdatePhase::Installing { .. })
    ));
    assert!(app.is_update_installing());

    app.apply_update_event(UpdateWorkerEvent::InstallCompleted(Ok(InstallOutcome {
        launcher_exe: loc.launcher_exe.clone(),
        is_macos_bundle: false,
        updated_files: vec!["mandrake-launcher".to_owned(), "mandrake".to_owned()],
    })));
    assert!(matches!(
        app.update_modal.as_ref().map(|m| &m.phase),
        Some(UpdatePhase::Installed { .. })
    ));
    assert!(!app.is_update_installing());
    assert!(app.can_play().is_ok());
    assert!(
        app.status_notice
            .as_deref()
            .is_some_and(|s| s.contains("v0.2.0"))
    );

    app.update_modal.as_mut().unwrap().open = false;
    app.open_update_modal(None);
    assert!(app.update_modal.as_ref().unwrap().open);
    assert!(matches!(
        app.update_modal.as_ref().map(|m| &m.phase),
        Some(UpdatePhase::Installed { .. })
    ));

    app.apply_update_event(UpdateWorkerEvent::InstallCompleted(Err(
        "SHA-256 checksum mismatch".to_owned(),
    )));
    assert!(matches!(
        app.update_modal.as_ref().map(|m| &m.phase),
        Some(UpdatePhase::Error {
            release: Some(_),
            ..
        })
    ));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn update_modal_renders_all_phases_in_dark_and_light_themes() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-update-render-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let release = sample_release_info();
    let loc = InstallLocation {
        install_root: dir.join("install"),
        launcher_exe: dir.join("install/mandrake-launcher"),
        is_macos_bundle: false,
    };

    let phases = vec![
        UpdatePhase::Checking,
        UpdatePhase::UpToDate {
            release: release.clone(),
            install_check: Ok(loc.clone()),
        },
        UpdatePhase::UpToDate {
            release: release.clone(),
            install_check: Err("Self-update disabled for Cargo dev build".to_owned()),
        },
        UpdatePhase::Available {
            release: release.clone(),
            install_check: Ok(loc.clone()),
        },
        UpdatePhase::Available {
            release: release.clone(),
            install_check: Err("Self-update disabled for Cargo dev build".to_owned()),
        },
        UpdatePhase::Downloading {
            release: release.clone(),
            downloaded: 9 * 1024 * 1024,
            total: Some(18 * 1024 * 1024),
        },
        UpdatePhase::Verifying {
            release: release.clone(),
        },
        UpdatePhase::Installing {
            release: release.clone(),
        },
        UpdatePhase::Installed {
            release: release.clone(),
            outcome: InstallOutcome {
                launcher_exe: loc.launcher_exe,
                is_macos_bundle: false,
                updated_files: vec!["mandrake-launcher".to_owned(), "mandrake".to_owned()],
            },
        },
        UpdatePhase::Error {
            message: "Could not reach GitHub Releases".to_owned(),
            release: Some(release),
        },
    ];

    for theme in [LauncherTheme::Dark, LauncherTheme::Light] {
        let ctx = egui::Context::default();
        LauncherApp::configure_style(&ctx);
        let mut app = LauncherApp::new(dir.clone(), None, Some(theme), None);
        app.apply_active_theme(&ctx);

        for phase in &phases {
            app.update_modal = Some(UpdateModalState {
                phase: phase.clone(),
                target: ReleaseTarget {
                    os: "linux",
                    arch: "x86_64",
                },
                open: true,
            });
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.render_header(ui);
                app.render_update_modal(ui.ctx());
            });
            output.textures_delta.clear();
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

fn sample_release_with_tag(tag: &str) -> ReleaseInfo {
    use crate::updater::{ArchiveFormat, ReleaseAsset, SemVer};
    ReleaseInfo {
        tag_name: tag.to_owned(),
        version: SemVer::parse(tag).expect("valid semver"),
        html_url: format!("https://github.com/bbeazley/mandrake/releases/tag/{tag}"),
        body: format!("## Highlights for {tag}\n- Self-updating launcher\n- Bug fixes"),
        asset: Some(ReleaseAsset {
            name: format!("mandrake-{tag}-linux-x86_64.tar.gz"),
            download_url: format!(
                "https://github.com/bbeazley/mandrake/releases/download/{tag}/mandrake-{tag}-linux-x86_64.tar.gz"
            ),
            size: 18 * 1024 * 1024,
        }),
        archive_format: Some(ArchiveFormat::TarGz),
        checksums_asset: Some(ReleaseAsset {
            name: "SHA256SUMS.txt".to_owned(),
            download_url: format!(
                "https://github.com/bbeazley/mandrake/releases/download/{tag}/SHA256SUMS.txt"
            ),
            size: 512,
        }),
    }
}

#[test]
fn silent_update_check_populates_clears_and_ignores_errors_silently() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-silent-update-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    assert!(app.update_rx.is_none());
    assert!(app.update_modal.is_none());
    assert!(app.available_update.is_none());
    assert!(app.visible_update_banner_release().is_none());

    let release = sample_release_with_tag("v0.2.0");
    let loc = InstallLocation {
        install_root: dir.join("install"),
        launcher_exe: dir.join("install/mandrake-launcher"),
        is_macos_bundle: false,
    };

    let (_tx_err, rx_err) = mpsc::channel();
    app.update_rx = Some(rx_err);
    app.apply_update_event(UpdateWorkerEvent::CheckCompleted(Err(
        "network timeout".to_owned()
    )));
    assert!(app.update_rx.is_none());
    assert!(app.update_modal.is_none());
    assert!(app.available_update.is_none());
    assert!(app.error_notice.is_none());
    assert!(app.status_notice.is_none());

    let (_tx_avail, rx_avail) = mpsc::channel();
    app.update_rx = Some(rx_avail);
    app.apply_update_event(UpdateWorkerEvent::CheckCompleted(Ok(Box::new(
        UpdateCheckOutcome {
            release: release.clone(),
            is_newer: true,
            install_check: Some(Ok(loc.clone())),
        },
    ))));
    assert!(app.update_rx.is_none());
    assert!(app.update_modal.is_none());
    assert!(app.error_notice.is_none());
    assert!(app.status_notice.is_none());
    assert_eq!(
        app.available_update
            .as_ref()
            .map(|o| o.release.tag_name.as_str()),
        Some("v0.2.0")
    );
    assert_eq!(
        app.visible_update_banner_release()
            .map(|r| r.tag_name.as_str()),
        Some("v0.2.0")
    );

    let (_tx_up, rx_up) = mpsc::channel();
    app.update_rx = Some(rx_up);
    app.apply_update_event(UpdateWorkerEvent::CheckCompleted(Ok(Box::new(
        UpdateCheckOutcome {
            release,
            is_newer: false,
            install_check: None,
        },
    ))));
    assert!(app.update_rx.is_none());
    assert!(app.update_modal.is_none());
    assert!(app.available_update.is_none());
    assert!(app.visible_update_banner_release().is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clicking_update_upgrades_inflight_silent_check_and_reuses_cached_available_outcome() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-upgrade-silent-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    let release = sample_release_with_tag("v0.2.0");
    let loc = InstallLocation {
        install_root: dir.join("install"),
        launcher_exe: dir.join("install/mandrake-launcher"),
        is_macos_bundle: false,
    };

    let (tx, rx) = mpsc::channel();
    app.update_rx = Some(rx);
    app.open_update_modal(None);
    assert!(matches!(
        app.update_modal.as_ref().map(|m| (&m.phase, m.open)),
        Some((UpdatePhase::Checking, true))
    ));
    assert!(app.update_rx.is_some());

    tx.send(UpdateWorkerEvent::CheckCompleted(Ok(Box::new(
        UpdateCheckOutcome {
            release: release.clone(),
            is_newer: true,
            install_check: Some(Ok(loc.clone())),
        },
    ))))
    .expect("send on existing silent-check channel");
    app.poll_update_events();
    assert!(app.update_rx.is_none());
    assert!(matches!(
        app.update_modal.as_ref().map(|m| &m.phase),
        Some(UpdatePhase::Available { .. })
    ));
    assert_eq!(
        app.available_update
            .as_ref()
            .map(|o| o.release.tag_name.as_str()),
        Some("v0.2.0")
    );

    app.update_modal = None;
    assert_eq!(
        app.available_update
            .as_ref()
            .map(|o| o.release.tag_name.as_str()),
        Some("v0.2.0")
    );

    app.open_update_modal(None);
    assert!(
        app.update_rx.is_none(),
        "opening modal with cached available_update must not spawn a second check"
    );
    match app.update_modal.as_ref().map(|m| (&m.phase, m.open)) {
        Some((
            UpdatePhase::Available {
                release: rel,
                install_check: Ok(_),
            },
            true,
        )) => {
            assert_eq!(rel.tag_name, "v0.2.0");
            assert_eq!(rel.body, release.body);
        }
        other => panic!("expected immediate Available modal, got {other:?}"),
    }

    app.apply_update_event(UpdateWorkerEvent::DownloadProgress {
        downloaded: 1024,
        total: Some(2048),
    });
    assert!(app.visible_update_banner_release().is_none());

    app.apply_update_event(UpdateWorkerEvent::InstallCompleted(Ok(InstallOutcome {
        launcher_exe: loc.launcher_exe,
        is_macos_bundle: false,
        updated_files: vec!["mandrake-launcher".to_owned()],
    })));
    assert!(app.available_update.is_none());
    assert!(app.visible_update_banner_release().is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dismissing_update_banner_persists_tag_keeps_header_available_and_reappears_for_newer_tag() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-dismiss-banner-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    let loc = InstallLocation {
        install_root: dir.join("install"),
        launcher_exe: dir.join("install/mandrake-launcher"),
        is_macos_bundle: false,
    };

    app.apply_update_event(UpdateWorkerEvent::CheckCompleted(Ok(Box::new(
        UpdateCheckOutcome {
            release: sample_release_with_tag("v0.2.0"),
            is_newer: true,
            install_check: Some(Ok(loc.clone())),
        },
    ))));
    assert_eq!(
        app.visible_update_banner_release()
            .map(|r| r.tag_name.as_str()),
        Some("v0.2.0")
    );

    app.dismiss_update_banner();
    assert!(app.visible_update_banner_release().is_none());
    assert_eq!(app.state.dismissed_update_tag.as_deref(), Some("v0.2.0"));
    assert_eq!(
        LauncherState::load(&dir).dismissed_update_tag.as_deref(),
        Some("v0.2.0")
    );
    assert_eq!(
        app.available_update
            .as_ref()
            .map(|o| o.release.tag_name.as_str()),
        Some("v0.2.0")
    );

    let mut reloaded_app = LauncherApp::new(dir.clone(), None, None, None);
    reloaded_app.apply_update_event(UpdateWorkerEvent::CheckCompleted(Ok(Box::new(
        UpdateCheckOutcome {
            release: sample_release_with_tag("v0.2.0"),
            is_newer: true,
            install_check: Some(Ok(loc.clone())),
        },
    ))));
    assert!(reloaded_app.visible_update_banner_release().is_none());
    assert!(reloaded_app.available_update.is_some());

    reloaded_app.apply_update_event(UpdateWorkerEvent::CheckCompleted(Ok(Box::new(
        UpdateCheckOutcome {
            release: sample_release_with_tag("v0.3.0"),
            is_newer: true,
            install_check: Some(Ok(loc)),
        },
    ))));
    assert_eq!(
        reloaded_app
            .visible_update_banner_release()
            .map(|r| r.tag_name.as_str()),
        Some("v0.3.0")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn update_banner_and_accented_header_button_render_in_dark_and_light_and_min_width() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-update-banner-render-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let release = sample_release_with_tag("v0.2.0");
    let loc = InstallLocation {
        install_root: dir.join("install"),
        launcher_exe: dir.join("install/mandrake-launcher"),
        is_macos_bundle: false,
    };

    for theme in [LauncherTheme::Dark, LauncherTheme::Light] {
        let ctx = egui::Context::default();
        LauncherApp::configure_style(&ctx);
        let mut app = LauncherApp::new(dir.clone(), None, Some(theme), None);
        app.apply_active_theme(&ctx);

        app.available_update = Some(UpdateCheckOutcome {
            release: release.clone(),
            is_newer: true,
            install_check: Some(Ok(loc.clone())),
        });

        for width in [980.0_f32, 780.0_f32] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(width, 560.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::Panel::top("test_header")
                    .frame(egui::Frame::new().inner_margin(Margin::symmetric(16, 10)))
                    .show(ui, |ui| {
                        app.render_header(ui);
                    });
                egui::CentralPanel::default().show(ui, |ui| {
                    app.render_banners(ui);
                    app.render_advanced_tab(ui);
                });
            });
            output.textures_delta.clear();
        }

        app.dismiss_update_banner();
        assert!(app.visible_update_banner_release().is_none());
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.render_header(ui);
            app.render_banners(ui);
        });
        output.textures_delta.clear();

        app.update_modal = Some(UpdateModalState {
            phase: UpdatePhase::Installed {
                release: release.clone(),
                outcome: InstallOutcome {
                    launcher_exe: loc.launcher_exe.clone(),
                    is_macos_bundle: false,
                    updated_files: vec!["mandrake-launcher".to_owned()],
                },
            },
            target: ReleaseTarget {
                os: "linux",
                arch: "x86_64",
            },
            open: false,
        });
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.render_header(ui);
            app.render_banners(ui);
        });
        output.textures_delta.clear();
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn update_check_skips_write_check_when_up_to_date_and_rechecks_err_on_reopen_and_blocks_missing_checksums()
 {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-update-c1-c11-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let mut checked = false;
    let up_to_date =
        LauncherApp::build_update_check_outcome(sample_release_with_tag("v0.2.0"), "0.2.0", || {
            checked = true;
            Err("should not be called".to_owned())
        });
    assert!(!up_to_date.is_newer);
    assert!(up_to_date.install_check.is_none());
    assert!(
        !checked,
        "install write check must not run when release is not newer"
    );

    let newer =
        LauncherApp::build_update_check_outcome(sample_release_with_tag("v0.3.0"), "0.2.0", || {
            checked = true;
            Err("stale permission error".to_owned())
        });
    assert!(newer.is_newer);
    assert!(checked);
    assert!(matches!(newer.install_check, Some(Err(_))));

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    let mut no_sums_release = sample_release_with_tag("v0.3.0");
    no_sums_release.checksums_asset = None;
    let loc = InstallLocation {
        install_root: dir.join("install"),
        launcher_exe: dir.join("install/mandrake-launcher"),
        is_macos_bundle: false,
    };
    app.update_modal = Some(UpdateModalState {
        phase: UpdatePhase::Available {
            release: no_sums_release,
            install_check: Ok(loc),
        },
        target: ReleaseTarget {
            os: "linux",
            arch: "x86_64",
        },
        open: true,
    });
    app.start_update_install(None);
    assert!(
        matches!(
            app.update_modal.as_ref().map(|m| &m.phase),
            Some(UpdatePhase::Available { .. })
        ),
        "start_update_install must refuse release without SHA256SUMS.txt"
    );

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        app.render_update_modal(ui.ctx());
    });
    output.textures_delta.clear();

    app.update_modal = None;
    app.available_update = Some(UpdateCheckOutcome {
        release: sample_release_with_tag("v0.3.0"),
        is_newer: true,
        install_check: Some(Err("old error".to_owned())),
    });
    app.open_update_modal(None);
    match app.update_modal.as_ref().map(|m| &m.phase) {
        Some(UpdatePhase::Available {
            install_check: Err(msg),
            ..
        }) => {
            assert_ne!(
                msg, "old error",
                "reopening Available modal after Err must re-check install permissions"
            );
        }
        Some(UpdatePhase::Available {
            install_check: Ok(_),
            ..
        }) => {}
        other => panic!("expected Available modal on reopen, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

fn collect_shape_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
    match shape {
        egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_owned()),
        egui::epaint::Shape::Vec(shapes) => {
            for child in shapes {
                collect_shape_texts(child, out);
            }
        }
        _ => {}
    }
}

fn build_synthetic_myth2_input_prefs(active_set: i16) -> Vec<u8> {
    let mut buf = vec![0u8; 0x0afc];
    buf[0x24..0x28].copy_from_slice(b"pref");
    buf[0x28..0x2c].copy_from_slice(b"inpu");
    buf[0x2c..0x30].copy_from_slice(&0x40u32.to_be_bytes());
    buf[0x38..0x3a].copy_from_slice(&3u16.to_be_bytes());
    buf[0x3c..0x40].copy_from_slice(b"mth2");

    let p = 0x40usize;
    buf[p..p + 2].copy_from_slice(&active_set.to_be_bytes());
    buf[p + 4..p + 6].copy_from_slice(&0x1000u16.to_be_bytes());

    let names = ["Right Handed", "Left Handed", "User 1", "User 2", "User 3"];
    for (i, name) in names.iter().enumerate() {
        let sb = p + 0x08 + i * 0x210;
        buf[sb..sb + name.len()].copy_from_slice(name.as_bytes());
        buf[sb + 0x5e..sb + 0x60].copy_from_slice(&(i as i16).to_be_bytes());
        let mb = p + 0xa58 + i * 0x14;
        buf[mb..mb + 4].copy_from_slice(&0x0201u32.to_be_bytes());
        buf[mb + 8..mb + 10].copy_from_slice(&0x0006u16.to_be_bytes());
    }

    let write_entry = |buf: &mut [u8], set_idx: usize, slot: usize, key: u16, aid: u16, af: u16| {
        let off = p + 0x08 + set_idx * 0x210 + 0x60 + slot * 8;
        buf[off..off + 2].copy_from_slice(&1u16.to_be_bytes());
        buf[off + 2..off + 4].copy_from_slice(&key.to_be_bytes());
        buf[off + 4..off + 6].copy_from_slice(&aid.to_be_bytes());
        buf[off + 6..off + 8].copy_from_slice(&af.to_be_bytes());
    };

    for (slot, &(action, key_name)) in crate::controls::RIGHT_HANDED_CAMERA_BINDINGS
        .iter()
        .enumerate()
    {
        let key = MythKey::from_name(key_name).unwrap().0 as u16;
        write_entry(&mut buf, 0, slot, key, action.engine_id().unwrap(), 0);
    }
    for (slot, &(action, key_name)) in crate::controls::LEFT_HANDED_CAMERA_BINDINGS
        .iter()
        .enumerate()
    {
        let key = MythKey::from_name(key_name).unwrap().0 as u16;
        write_entry(&mut buf, 1, slot, key, action.engine_id().unwrap(), 0);
    }

    let u1 = p + 0x08 + 2 * 0x210;
    buf[u1 + 0x40..u1 + 0x44].copy_from_slice(&0x0040u32.to_be_bytes());
    buf[u1 + 0x5d] = 2;
    let m1 = p + 0xa58 + 2 * 0x14;
    buf[m1..m1 + 4].copy_from_slice(&(0x0001u32 | 0x0040u32 | 0x0400u32).to_be_bytes());
    buf[m1 + 8..m1 + 10].copy_from_slice(&0x0004u16.to_be_bytes());

    let user1_bindings: [(ControlAction, Option<&str>); 12] = [
        (ControlAction::MoveForward, Some("I")),
        (ControlAction::MoveBackward, Some("K")),
        (ControlAction::MoveLeft, Some("J")),
        (ControlAction::MoveRight, Some("L")),
        (ControlAction::TurnLeft, Some("U")),
        (ControlAction::TurnRight, Some("O")),
        (ControlAction::OrbitLeft, Some("Y")),
        (ControlAction::OrbitRight, Some("P")),
        (ControlAction::ZoomIn, Some("N")),
        (ControlAction::ZoomOut, Some("M")),
        (ControlAction::StopUnits, Some("Space")),
        (ControlAction::Taunt, None),
    ];
    for (slot, (action, key_name)) in user1_bindings.into_iter().enumerate() {
        let key_code = key_name.map_or(0xFFFFu16, |n| MythKey::from_name(n).unwrap().0 as u16);
        write_entry(&mut buf, 2, slot, key_code, action.engine_id().unwrap(), 0);
    }
    write_entry(
        &mut buf,
        2,
        12,
        MythKey::from_name("1").unwrap().0 as u16,
        25,
        0x20,
    );

    buf
}

#[test]
fn import_myth2_controls_auto_detects_preselects_active_imports_persists_and_preserves_client_keys()
{
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-myth2-import-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let m2_dir = dir.join("myth2");
    let mut dng2 = vec![0u8; 128];
    dng2[0..2].copy_from_slice(&2u16.to_be_bytes());
    dng2[124..128].copy_from_slice(b"dng2");
    std::fs::create_dir_all(m2_dir.join("tags")).expect("create m2 tags");
    std::fs::write(m2_dir.join("tags/small install"), &dng2).expect("write m2 tag");
    write_required_myth2_patches(&m2_dir, &dng2);

    let prefs_dir = m2_dir.join("Preferences");
    std::fs::create_dir_all(&prefs_dir).expect("create Preferences dir");
    let input_path = prefs_dir.join("Input");
    std::fs::write(&input_path, build_synthetic_myth2_input_prefs(2))
        .expect("write synthetic preferences/input");

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    app.folders
        .set_dir(&dir, Game::Myth2, &m2_dir)
        .expect("set m2 dir");

    app.store
        .clone_preset(
            &PresetId::Shipped(ShippedPreset::ModernRetro),
            "MyMyth2Keys",
            None,
            None,
            None,
        )
        .expect("clone custom preset");
    app.select_preset(PresetId::Custom("MyMyth2Keys".to_owned()));

    let custom_quit = vec![KeyBinding::parse("Ctrl+Shift+Q").unwrap()];
    let custom_shot = vec![KeyBinding::parse("F12").unwrap()];
    let custom_speed = vec![KeyBinding::parse("Page Up").unwrap()];
    app.controls
        .profile_mut(ControlsProfile::Myth2)
        .set_bindings(ControlAction::Quit, custom_quit.clone());
    app.controls
        .profile_mut(ControlsProfile::Myth2)
        .set_bindings(ControlAction::Screenshot, custom_shot.clone());
    app.controls
        .profile_mut(ControlsProfile::Myth2)
        .set_bindings(ControlAction::GameSpeedUp, custom_speed.clone());
    app.on_controls_edited(ControlsProfile::Myth2);

    app.active_tab = LauncherTab::Controls;
    app.open_import_myth2_controls_modal();

    let chosen_set = match &app.modal {
        Some(ModalDialog::ImportMyth2Controls {
            target_profile,
            source_path,
            parsed: Ok(prefs),
            selected_set,
        }) => {
            assert_eq!(*target_profile, ControlsProfile::Myth2);
            let detected_path = source_path.as_deref().expect("detected input prefs path");
            assert_eq!(detected_path, input_path.as_path());
            assert_eq!(
                std::fs::canonicalize(detected_path).expect("canonicalize detected path"),
                std::fs::canonicalize(&input_path).expect("canonicalize expected path"),
            );
            assert_eq!(prefs.sets.len(), 5);
            assert_eq!(prefs.active_set, 2);
            assert_eq!(*selected_set, 2);
            prefs.sets[*selected_set].clone()
        }
        other => panic!("expected parsed ImportMyth2Controls modal, got {other:?}"),
    };

    for theme in [LauncherTheme::Dark, LauncherTheme::Light] {
        let ctx = egui::Context::default();
        LauncherApp::configure_style(&ctx);
        app.active_theme = theme;
        app.apply_active_theme(&ctx);
        for (width, height) in [(980.0_f32, 720.0_f32), (780.0_f32, 560.0_f32)] {
            let screen =
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(width, height));
            let mut last_output = None;
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        app.render_controls_tab(ui);
                    });
                    app.render_modals(ui.ctx());
                });
                output.textures_delta.clear();
                last_output = Some(output);
            }
            let output = last_output.expect("rendered frame");
            let mut texts = Vec::new();
            let mut modal_bounds = egui::Rect::NOTHING;
            for clipped in &output.shapes {
                collect_shape_texts(&clipped.shape, &mut texts);
                let rect = clipped.shape.visual_bounding_rect();
                if rect.is_finite()
                    && clipped.clip_rect.width() <= 600.0
                    && clipped.clip_rect.width() >= 400.0
                {
                    modal_bounds = modal_bounds.union(rect);
                }
            }
            assert!(
                texts.iter().any(|t| t.contains("Import from Myth II")),
                "Controls tab must show Import from Myth II button"
            );
            assert!(
                texts
                    .iter()
                    .any(|t| t.contains("Import Controls from Myth II")),
                "Import modal title must render"
            );
            for expected in [
                "Right Handed",
                "Left Handed",
                "User 1",
                "User 2",
                "User 3",
                "Active in Myth II",
                "Preview: User 1",
                "Browse",
                "Import",
                "Cancel",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(expected)),
                    "Import modal must render `{expected}` at {width}x{height} ({theme:?})"
                );
            }
            assert!(
                modal_bounds.is_finite() && modal_bounds.width() > 400.0,
                "Modal bounds should be valid at {width}x{height} ({theme:?}): {modal_bounds:?}"
            );
            assert!(
                modal_bounds.min.x >= -1.0
                    && modal_bounds.min.y >= -1.0
                    && modal_bounds.max.x <= width + 1.0
                    && modal_bounds.max.y <= height + 1.0,
                "Import modal must fit inside {width}x{height} viewport ({theme:?}), got {modal_bounds:?}"
            );
        }
    }

    app.apply_myth2_controls_import(ControlsProfile::Myth2, &chosen_set);
    assert!(app.modal.is_none());
    assert!(app.error_notice.is_none());
    assert!(
        app.status_notice
            .as_deref()
            .is_some_and(|s| s.contains("User 1") && s.contains("[controls]"))
    );

    let m2_cfg = app.controls.profile(ControlsProfile::Myth2);
    assert_eq!(
        m2_cfg.bindings(ControlAction::MoveForward),
        &[KeyBinding::parse("I").unwrap()]
    );
    assert_eq!(
        m2_cfg.bindings(ControlAction::StopUnits),
        &[KeyBinding::parse("Space").unwrap()]
    );
    assert_eq!(
        m2_cfg.bindings(ControlAction::PresetSelection1),
        &[KeyBinding::parse("1").unwrap()]
    );
    assert!(m2_cfg.bindings(ControlAction::Taunt).is_empty());
    assert_eq!(m2_cfg.options.right_click, RightClickOption::AttackGround);
    assert_eq!(m2_cfg.options.mouse_wheel, MouseWheelOption::CyclePresets);
    assert_eq!(m2_cfg.options.caps_lock, CapsLockOption::HealthBars);
    assert_eq!(
        m2_cfg.options.horiz_mouse_movement,
        HorizMouseMovementOption::Rotate
    );
    assert!(m2_cfg.options.right_click_through_ui);
    assert!(!m2_cfg.options.system_keyboard_layout);
    assert_eq!(m2_cfg.bindings(ControlAction::Quit), custom_quit.as_slice());
    assert_eq!(
        m2_cfg.bindings(ControlAction::Screenshot),
        custom_shot.as_slice()
    );
    assert_eq!(
        m2_cfg.bindings(ControlAction::GameSpeedUp),
        custom_speed.as_slice()
    );

    let reloaded = app
        .store
        .load(&PresetId::Custom("MyMyth2Keys".to_owned()))
        .expect("reload persisted custom preset");
    assert_eq!(reloaded.controls.myth2, *m2_cfg);

    let bad_file = dir.join("bad_input");
    std::fs::write(&bad_file, b"not a myth2 prefs file").expect("write bad file");
    app.open_import_myth2_controls_modal();
    app.load_myth2_controls_import_file(bad_file.clone());
    assert!(matches!(
        &app.modal,
        Some(ModalDialog::ImportMyth2Controls {
            source_path: Some(p),
            parsed: Err(_),
            ..
        }) if p == &bad_file
    ));

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        app.render_modals(ui.ctx());
    });
    output.textures_delta.clear();

    app.select_preset(PresetId::Shipped(ShippedPreset::ModernRetro));
    app.apply_myth2_controls_import(ControlsProfile::Tfl, &chosen_set);
    assert!(app.shipped_modified);
    assert!(
        app.status_notice
            .as_deref()
            .is_some_and(|s| s.contains("User 1") && s.contains("[tfl.controls]"))
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn metaserver_host_override_loads_edits_clears_validates_and_preserves_credentials() {
    use crate::toml_patch::read_metaserver_host_overrides;

    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-metaserver-host-override-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let profile_path = dir.join(NET_PROFILE_NAME);
    std::fs::write(
        &profile_path,
        "\
# Multiplayer profile and metaserver credentials, shared across presets.
[net]
name = \"PlayerOne\"

[net.metaserver]
# Keep credentials
login = \"player_one\"
password = \"deadbeef0102\"
save_password = true
host_override = \"initial.example:6321\"

[net.tfl.metaserver]
login = \"tfl_player\"
password = \"cafebabe\"

[net.m3]
name = \"WolfPlayer\"

[net.m3.metaserver]
login = \"m3_player\"
password = \"feedface\"
host_override = \"initial-m3.example:6321\"
",
    )
    .expect("write initial net_profile.toml");

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    assert_eq!(app.metaserver_host_myth2_input, "initial.example:6321");
    assert_eq!(app.metaserver_host_tfl_input, DEFAULT_METASERVER_HOST);
    assert_eq!(app.metaserver_host_m3_input, "initial-m3.example:6321");

    app.metaserver_host_myth2_input = "myserver.local:".to_owned();
    app.on_metaserver_host_edited(Game::Myth2);
    app.metaserver_host_m3_input = "bad m3:0".to_owned();
    app.on_metaserver_host_edited(Game::Myth3);
    let after_invalid = std::fs::read_to_string(&profile_path).expect("read after invalid");
    assert_eq!(
        read_metaserver_host_overrides(&after_invalid)
            .myth2
            .as_deref(),
        Some("initial.example:6321"),
        "invalid mid-typing value must not clobber disk"
    );
    assert_eq!(
        read_metaserver_host_overrides(&after_invalid).m3.as_deref(),
        Some("initial-m3.example:6321"),
        "invalid mid-typing Myth III value must not clobber disk"
    );

    app.metaserver_host_myth2_input = "myserver.local:6321".to_owned();
    app.on_metaserver_host_edited(Game::Myth2);
    app.metaserver_host_tfl_input = "[::1]:6322".to_owned();
    app.on_metaserver_host_edited(Game::Tfl);
    app.metaserver_host_m3_input = "m3server.local:6323".to_owned();
    app.on_metaserver_host_edited(Game::Myth3);
    assert!(app.error_notice.is_none());

    let after_valid = std::fs::read_to_string(&profile_path).expect("read after valid");
    assert!(after_valid.contains("# Keep credentials"));
    assert!(after_valid.contains("login = \"player_one\""));
    assert!(after_valid.contains("password = \"deadbeef0102\""));
    assert!(after_valid.contains("login = \"tfl_player\""));
    assert!(after_valid.contains("password = \"cafebabe\""));
    assert!(after_valid.contains("name = \"WolfPlayer\""));
    assert!(after_valid.contains("login = \"m3_player\""));
    assert!(after_valid.contains("password = \"feedface\""));
    assert_eq!(
        read_metaserver_host_overrides(&after_valid),
        MetaserverHostOverrides {
            myth2: Some("myserver.local:6321".to_owned()),
            tfl: Some("[::1]:6322".to_owned()),
            m3: Some("m3server.local:6323".to_owned()),
        }
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&profile_path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    app.clear_metaserver_host_override(Game::Myth2);
    app.clear_metaserver_host_override(Game::Myth3);
    assert!(app.metaserver_host_myth2_input.is_empty());
    assert_eq!(app.metaserver_host_m3_input, DEFAULT_METASERVER_HOST);
    assert!(app.error_notice.is_none());
    let after_clear = std::fs::read_to_string(&profile_path).expect("read after clear");
    assert_eq!(
        read_metaserver_host_overrides(&after_clear),
        MetaserverHostOverrides {
            myth2: None,
            tfl: Some("[::1]:6322".to_owned()),
            m3: None,
        }
    );
    assert!(after_clear.contains("password = \"deadbeef0102\""));
    assert!(after_clear.contains("name = \"WolfPlayer\""));
    assert!(after_clear.contains("password = \"feedface\""));

    app.metaserver_host_tfl_input = "META.BAGRADA.NET".to_owned();
    app.on_metaserver_host_edited(Game::Tfl);
    let after_default_tfl = std::fs::read_to_string(&profile_path).expect("read after default tfl");
    assert_eq!(read_metaserver_host_overrides(&after_default_tfl).tfl, None);

    app.metaserver_host_tfl_input = "meta.bagrada.net:6322".to_owned();
    app.on_metaserver_host_edited(Game::Tfl);
    let after_port_tfl = std::fs::read_to_string(&profile_path).expect("read after custom port");
    assert_eq!(
        read_metaserver_host_overrides(&after_port_tfl)
            .tfl
            .as_deref(),
        Some("meta.bagrada.net:6322")
    );
    app.clear_metaserver_host_override(Game::Tfl);
    assert_eq!(app.metaserver_host_tfl_input, DEFAULT_METASERVER_HOST);
    let after_reset_tfl = std::fs::read_to_string(&profile_path).expect("read after reset tfl");
    assert_eq!(read_metaserver_host_overrides(&after_reset_tfl).tfl, None);

    std::fs::write(
        &profile_path,
        "[net.metaserver]\nhost_override = \"reloaded.example:6321\"\n[net.m3.metaserver]\nhost_override = \"reloaded-m3.example:6323\"\n",
    )
    .expect("overwrite externally");
    app.reload_metaserver_host_overrides();
    assert_eq!(app.metaserver_host_myth2_input, "reloaded.example:6321");
    assert_eq!(app.metaserver_host_tfl_input, DEFAULT_METASERVER_HOST);
    assert_eq!(app.metaserver_host_m3_input, "reloaded-m3.example:6323");

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);
    app.metaserver_host_tfl_input = "bad:0".to_owned();
    app.metaserver_host_m3_input = "bad-m3:".to_owned();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        app.render_advanced_tab(ui);
    });
    let mut texts = Vec::new();
    for clipped in &output.shapes {
        collect_shape_texts(&clipped.shape, &mut texts);
    }
    assert!(texts.iter().any(|t| t == "Myth III:"));
    assert!(texts.iter().any(|t| t == "Clear"));
    assert!(texts.iter().any(|t| t == "Reset"));
    output.textures_delta.clear();

    let fresh_dir = dir.join("fresh");
    std::fs::create_dir_all(&fresh_dir).expect("create fresh dir");
    let fresh_app = LauncherApp::new(fresh_dir, None, None, None);
    assert!(fresh_app.metaserver_host_myth2_input.is_empty());
    assert_eq!(fresh_app.metaserver_host_tfl_input, DEFAULT_METASERVER_HOST);
    assert_eq!(fresh_app.metaserver_host_m3_input, DEFAULT_METASERVER_HOST);
    assert_eq!(
        fresh_app.metaserver_host_saved,
        MetaserverHostOverrides::default()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn metaserver_host_override_surfaces_disk_write_errors() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-metaserver-write-err-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(NET_PROFILE_NAME)).expect("create blocking dir");

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    app.metaserver_host_myth2_input = "myserver.local:6321".to_owned();
    app.on_metaserver_host_edited(Game::Myth2);
    assert!(
        app.error_notice
            .as_deref()
            .is_some_and(|msg| msg.contains(NET_PROFILE_NAME))
    );
    assert_eq!(app.metaserver_host_saved.myth2, None);

    app.error_notice = None;
    app.metaserver_host_m3_input = "m3server.local:6321".to_owned();
    app.on_metaserver_host_edited(Game::Myth3);
    assert!(
        app.error_notice
            .as_deref()
            .is_some_and(|msg| msg.contains(NET_PROFILE_NAME))
    );
    assert_eq!(app.metaserver_host_saved.m3, None);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_scale_override_applies_without_clobbering_saved_preference() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-scale-override-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let saved = LauncherState {
        ui_scale_pct: 125,
        ..LauncherState::default()
    };
    saved.save(&dir).expect("save 125% scale");

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);
    assert!(!ctx.options(|o| o.zoom_with_keyboard));

    let mut app = LauncherApp::new(dir.clone(), None, None, Some(150));
    app.apply_active_scale(&ctx);
    let mut output = ctx.run_ui(egui::RawInput::default(), |_ui| {});
    output.textures_delta.clear();
    assert_eq!(app.active_scale_pct, 150);
    assert_eq!(app.state.ui_scale_pct, 125);
    assert!((ctx.zoom_factor() - 1.5).abs() < 1e-5);

    app.save_launcher_state();
    assert_eq!(LauncherState::load(&dir).ui_scale_pct, 125);

    app.select_scale(&ctx, 175);
    let mut output = ctx.run_ui(egui::RawInput::default(), |_ui| {});
    output.textures_delta.clear();
    assert_eq!(app.active_scale_pct, 175);
    assert_eq!(app.state.ui_scale_pct, 175);
    assert!((ctx.zoom_factor() - 1.75).abs() < 1e-5);
    assert_eq!(LauncherState::load(&dir).ui_scale_pct, 175);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn keyboard_scale_shortcuts_step_clamp_reset_persist_and_respect_key_capture() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-scale-shortcuts-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    app.apply_active_scale(&ctx);

    let send_shortcut = |ctx: &egui::Context, app: &mut LauncherApp, key: egui::Key| {
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            app.handle_scale_shortcuts(ui.ctx());
        });
        output.textures_delta.clear();
    };

    send_shortcut(&ctx, &mut app, egui::Key::Equals);
    assert_eq!(app.active_scale_pct, 110);
    assert_eq!(LauncherState::load(&dir).ui_scale_pct, 110);

    send_shortcut(&ctx, &mut app, egui::Key::Plus);
    assert_eq!(app.active_scale_pct, 120);
    assert_eq!(LauncherState::load(&dir).ui_scale_pct, 120);

    send_shortcut(&ctx, &mut app, egui::Key::Minus);
    assert_eq!(app.active_scale_pct, 110);
    assert_eq!(LauncherState::load(&dir).ui_scale_pct, 110);

    for _ in 0..12 {
        send_shortcut(&ctx, &mut app, egui::Key::Plus);
    }
    assert_eq!(app.active_scale_pct, LAUNCHER_SCALE_MAX_PCT);
    assert_eq!(
        LauncherState::load(&dir).ui_scale_pct,
        LAUNCHER_SCALE_MAX_PCT
    );

    for _ in 0..20 {
        send_shortcut(&ctx, &mut app, egui::Key::Minus);
    }
    assert_eq!(app.active_scale_pct, LAUNCHER_SCALE_MIN_PCT);
    assert_eq!(
        LauncherState::load(&dir).ui_scale_pct,
        LAUNCHER_SCALE_MIN_PCT
    );

    send_shortcut(&ctx, &mut app, egui::Key::Num0);
    assert_eq!(app.active_scale_pct, LAUNCHER_SCALE_DEFAULT_PCT);
    assert_eq!(
        LauncherState::load(&dir).ui_scale_pct,
        LAUNCHER_SCALE_DEFAULT_PCT
    );

    app.key_capture = Some(KeyCaptureState {
        profile: ControlsProfile::Myth2,
        action: ControlAction::ZoomIn,
        pending_modifier: None,
    });
    send_shortcut(&ctx, &mut app, egui::Key::Plus);
    send_shortcut(&ctx, &mut app, egui::Key::Equals);
    send_shortcut(&ctx, &mut app, egui::Key::Minus);
    assert_eq!(app.active_scale_pct, LAUNCHER_SCALE_DEFAULT_PCT);
    assert_eq!(
        LauncherState::load(&dir).ui_scale_pct,
        LAUNCHER_SCALE_DEFAULT_PCT
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn header_and_advanced_appearance_controls_render_across_scales_and_narrow_widths() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-scale-render-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    for theme in [LauncherTheme::Dark, LauncherTheme::Light] {
        let ctx = egui::Context::default();
        LauncherApp::configure_style(&ctx);
        let mut app = LauncherApp::new(dir.clone(), None, Some(theme), Some(150));
        app.apply_active_theme(&ctx);
        app.apply_active_scale(&ctx);

        for width in [980.0_f32, 720.0_f32, 460.0_f32] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(width, 2000.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::Panel::top("scale_test_header").show(ui, |ui| {
                    app.render_header(ui);
                });
                egui::CentralPanel::default().show(ui, |ui| {
                    app.render_advanced_tab(ui);
                });
            });
            output.textures_delta.clear();
            let mut texts = Vec::new();
            for clipped in &output.shapes {
                collect_shape_texts(&clipped.shape, &mut texts);
            }
            for expected in [
                "Scale:",
                "Launcher Appearance",
                "Launcher Theme:",
                "Launcher Scale:",
                "75%",
                "100%",
                "125%",
                "150%",
                "175%",
                "200%",
                "Reset",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(expected)),
                    "missing `{expected}` at width={width} ({theme:?})"
                );
            }
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn footer_and_modals_clamp_within_narrow_200_percent_viewport_and_track_session_overrides() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-narrow-modals-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);
    let mut app = LauncherApp::new(dir.clone(), None, Some(LauncherTheme::Dark), Some(200));
    assert!(!app.theme_changed_in_session);
    assert!(!app.scale_changed_in_session);

    app.select_theme(&ctx, LauncherTheme::Light);
    app.select_scale(&ctx, 175);
    assert!(app.theme_changed_in_session);
    assert!(app.scale_changed_in_session);

    app.open_import_myth2_controls_modal();
    app.update_modal = Some(UpdateModalState {
        phase: UpdatePhase::Checking,
        target: ReleaseTarget::current(),
        open: true,
    });

    let narrow_w = 460.0_f32;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::Vec2::new(narrow_w, 700.0),
        )),
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        egui::Panel::bottom("narrow_footer").show(ui, |ui| {
            app.render_footer(ui);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            app.render_display_tab(ui);
        });
        let inner_ctx = ui.ctx().clone();
        app.render_modals(&inner_ctx);
        app.render_update_modal(&inner_ctx);
    });
    output.textures_delta.clear();

    for clipped in &output.shapes {
        assert!(
            clipped.clip_rect.right() <= narrow_w + 1.0,
            "clipped shape exceeded narrow viewport width ({narrow_w}): {:?}",
            clipped.clip_rect
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn display_and_controls_tabs_render_async_streaming_gtao_hint_and_builtin_shortcuts() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-streaming-and-console-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);
    let mut app = LauncherApp::new(dir.clone(), None, Some(LauncherTheme::Dark), None);
    assert!(app.prefs.async_streaming);
    assert_eq!(
        app.prefs.stream_budget_mb_tenths,
        STREAM_BUDGET_TENTHS_DEFAULT
    );

    app.select_preset(PresetId::Shipped(ShippedPreset::Original));
    assert_eq!(app.prefs.sampling, SamplingPref::Linear);

    let mut display_texts = Vec::new();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            app.render_display_tab(ui);
        });
    });
    for clipped in &output.shapes {
        collect_shape_texts(&clipped.shape, &mut display_texts);
    }
    output.textures_delta.clear();
    for expected in [
        "Async Asset Streaming",
        "Stream detail textures, HD sprites, and Myth III textures asynchronously",
        "Streaming Upload Budget",
        "2 MB",
        "4 MB Default",
        "8 MB",
        "16 MB",
        "Enable plugin high-res sprites and 3D model textures (d256)",
    ] {
        assert!(
            display_texts.iter().any(|t| t.contains(expected)),
            "Display tab missing `{expected}`"
        );
    }

    for matching in [
        "",
        "console",
        "settings",
        "cvar",
        "tilde",
        "backquote",
        "~",
        "F8",
        "zoom",
        "scale",
        "ctrl+",
        "brightness",
        "night",
    ] {
        assert!(
            LauncherApp::matches_builtin_shortcuts_query(matching),
            "expected `{matching}` to match built-in shortcuts card"
        );
    }
    for non_matching in ["taunt", "quicksave", "formation", "w"] {
        assert!(
            !LauncherApp::matches_builtin_shortcuts_query(non_matching),
            "expected `{non_matching}` not to match built-in shortcuts card"
        );
    }

    app.controls_search = "cvar".to_owned();
    let mut controls_texts = Vec::new();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            app.render_controls_tab(ui);
        });
    });
    for clipped in &output.shapes {
        collect_shape_texts(&clipped.shape, &mut controls_texts);
    }
    output.textures_delta.clear();
    for expected in [
        "In-Game Console & Built-In Shortcuts",
        "Shift + ~ (Backquote)",
        "Toggle floating In-Game Settings Console",
        "Ctrl + + / Ctrl + -",
        "Step in-game UI zoom live",
        "[ / ] (rebindable below)",
        "Step Night Brightness (-50% to +100%)",
    ] {
        assert!(
            controls_texts.iter().any(|t| t.contains(expected)),
            "Controls tab missing `{expected}` when searching `cvar`"
        );
    }

    app.controls_search = "taunt".to_owned();
    let mut filtered_texts = Vec::new();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            app.render_controls_tab(ui);
        });
    });
    for clipped in &output.shapes {
        collect_shape_texts(&clipped.shape, &mut filtered_texts);
    }
    output.textures_delta.clear();
    assert!(
        !filtered_texts
            .iter()
            .any(|t| t.contains("In-Game Console & Built-In Shortcuts")),
        "Built-in shortcuts card must hide for unrelated search `taunt`"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reload_after_game_exit_picks_up_disk_changes_and_preserves_dirty_launcher_state() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-post-game-reload-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    let custom_id = app
        .store
        .clone_preset(
            &PresetId::Shipped(ShippedPreset::ModernRetro),
            "LiveSession",
            None,
            None,
            None,
        )
        .expect("clone preset");
    app.select_preset(custom_id.clone());
    assert!(app.prefs.async_streaming);
    assert_eq!(app.prefs.stream_budget_mb_tenths, 40);
    assert_eq!(app.prefs.night_brightness, 0);

    let custom_path = app.store.custom_path("LiveSession");
    let updated_preset = "\
[display]
ui_scale = 250
night_brightness = 40
async_streaming = false
stream_budget_mb = 16.0

[interface]
status_bar_visible = false
control_bar = true

[fog.map.cr01]
opacity = 0.25
";
    std::fs::write(&custom_path, updated_preset).expect("simulate in-game preset save");
    std::fs::write(
        dir.join("mandrake.ExternalNew.toml"),
        "[display]\nvsync = true\n",
    )
    .expect("write external custom preset");
    std::fs::write(
        dir.join("mandrake.toml"),
        "[experimental]\nm3_maps_in_myth2 = true\n\n[plugins]\nauto_fetch = false\nallow_peer_uploads = true\nregistry_url = \"https://tain.totalcodex.net/registry.json\"\n",
    )
    .expect("simulate in-game mandrake.toml updates");
    std::fs::write(
        dir.join(NET_PROFILE_NAME),
        "[net.metaserver]\nhost_override = \"meta.example:6321\"\n",
    )
    .expect("simulate net_profile.toml update");

    let ctx = egui::Context::default();
    let (tx, rx) = mpsc::channel();
    app.running_rx = Some(rx);
    tx.send(LaunchOutcome {
        success: true,
        exit_code: Some(0),
        signal: None,
        stderr_tail: String::new(),
        spawn_error: None,
    })
    .expect("send game exit outcome");
    app.poll_background_tasks(&ctx);

    assert!(app.running_rx.is_none());
    assert_eq!(app.prefs.ui_scale, UiScalePref::Pct250);
    assert_eq!(app.prefs.night_brightness, 40);
    assert!(!app.prefs.async_streaming);
    assert_eq!(app.prefs.stream_budget_mb_tenths, 160);
    assert!(!app.prefs.status_bar_visible);
    assert!(app.prefs.control_bar);
    assert!(app.per_map_text.contains("[fog.map.cr01]"));
    assert!(!app.per_map_is_dirty());
    assert!(app.store.custom_names().contains(&"ExternalNew".to_owned()));
    assert!(app.experimental_m3_maps);
    assert_eq!(app.metaserver_host_myth2_input, "meta.example:6321");
    let (reg_settings, reg_input) = app.plugins_tab.registry_settings_and_input();
    assert!(!reg_settings.auto_fetch);
    assert!(reg_settings.allow_peer_uploads);
    assert_eq!(
        reg_settings.registry_url,
        "https://tain.totalcodex.net/registry.json"
    );
    assert_eq!(reg_input, "https://tain.totalcodex.net/registry.json");

    app.per_map_text
        .push_str("\n[fog.map.84fd]\nopacity = 0.4\n");
    assert!(app.per_map_is_dirty());
    std::fs::write(
        &custom_path,
        "[display]\nnight_brightness = -30\n[fog.map.cr01]\nopacity = 0.1\n",
    )
    .expect("external edit while per_map dirty");
    app.reload_after_game_exit();
    assert_eq!(
        app.prefs.night_brightness, 40,
        "dirty per-map editor must not be clobbered by reload"
    );
    assert!(app.per_map_text.contains("[fog.map.84fd]"));

    app.select_preset(PresetId::Shipped(ShippedPreset::ModernRetro));
    app.prefs.night_brightness = 50;
    app.on_preferences_edited();
    assert!(app.shipped_modified);
    app.reload_after_game_exit();
    assert!(app.shipped_modified);
    assert_eq!(app.prefs.night_brightness, 50);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_and_play_footer_and_clone_modal_save_custom_preset_and_launch() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-save-and-play-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let m2_dir = dir.join("myth2");
    let mut dng2 = vec![0u8; 128];
    dng2[0..2].copy_from_slice(&2u16.to_be_bytes());
    dng2[124..128].copy_from_slice(b"dng2");
    std::fs::create_dir_all(m2_dir.join("tags")).expect("create m2 tags");
    std::fs::write(m2_dir.join("tags/small install"), &dng2).expect("write m2 tag");
    write_required_myth2_patches(&m2_dir, &dng2);

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);
    let mut app = LauncherApp::new(dir.clone(), None, Some(LauncherTheme::Dark), Some(200));
    app.apply_active_theme(&ctx);
    app.folders
        .set_dir(&dir, Game::Myth2, &m2_dir)
        .expect("set m2 dir");

    app.prefs.async_streaming = false;
    app.prefs.stream_budget_mb_tenths = 80;
    app.on_preferences_edited();
    assert!(app.shipped_modified);
    assert!(
        app.can_play().is_err(),
        "can_play() invariant must keep returning Err while shipped_modified is true"
    );
    assert!(app.can_play_ignoring_shipped_modified().is_ok());

    for width in [980.0_f32, 460.0_f32] {
        app.modal = Some(ModalDialog::ClonePreset {
            name_input: app.store.suggest_clone_name(&app.state.preset),
            save_pending_edits: true,
            play_after_save: true,
        });
        let mut last_output = None;
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(width, 700.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::Panel::bottom("save_play_footer").show(ui, |ui| {
                    app.render_footer(ui);
                });
                egui::CentralPanel::default().show(ui, |_ui| {});
                let inner_ctx = ui.ctx().clone();
                app.render_modals(&inner_ctx);
            });
            output.textures_delta.clear();
            last_output = Some(output);
        }
        let output = last_output.expect("rendered frame");
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            assert!(
                clipped.clip_rect.right() <= width + 1.0,
                "Save & Play footer/modal overflowed width {width}: {:?}",
                clipped.clip_rect
            );
            collect_shape_texts(&clipped.shape, &mut texts);
        }
        for expected in [
            "Save & Play...",
            "Discard",
            "Save Custom Preset & Play",
            "Save & Play",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(expected)),
                "missing `{expected}` at width {width}: {texts:?}"
            );
        }
    }

    #[cfg(unix)]
    {
        app.mandrake_bin = PathBuf::from("true");
        app.submit_clone_preset_modal(&ctx, "QuickPlay".to_owned(), true, true);
        assert!(app.modal.is_none());
        assert!(!app.shipped_modified);
        assert_eq!(app.state.preset, PresetId::Custom("QuickPlay".to_owned()));
        let saved = app
            .store
            .load(&PresetId::Custom("QuickPlay".to_owned()))
            .expect("load saved custom preset");
        assert!(!saved.preferences.async_streaming);
        assert_eq!(saved.preferences.stream_budget_mb_tenths, 80);
        assert!(
            app.running_rx.is_some(),
            "play_after_save must immediately launch after saving custom preset"
        );
        if let Some(rx) = app.running_rx.take() {
            let outcome = rx.recv().expect("receive dummy game completion");
            assert!(outcome.success);
        }
    }

    #[cfg(not(unix))]
    {
        app.state.extra_args = "\"unclosed".to_owned();
        app.submit_clone_preset_modal(&ctx, "QuickPlay".to_owned(), true, true);
        assert!(app.modal.is_none());
        assert!(!app.shipped_modified);
        assert_eq!(app.state.preset, PresetId::Custom("QuickPlay".to_owned()));
        assert!(app.error_notice.is_some());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ballistic_entry_points_and_plugin_notice_forward_data_dirs_theme_and_plugin() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-ballistic-ui-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let m2_dir = dir.join("myth2");
    let m3_dir = dir.join("myth3");

    let mut dng2 = vec![0u8; 128];
    dng2[0..2].copy_from_slice(&2u16.to_be_bytes());
    dng2[124..128].copy_from_slice(b"dng2");

    std::fs::create_dir_all(m2_dir.join("tags")).expect("create m2 tags");
    std::fs::write(m2_dir.join("tags/small install"), &dng2).expect("write m2 tag");
    write_required_myth2_patches(&m2_dir, &dng2);
    std::fs::create_dir_all(m3_dir.join("tags")).expect("create m3 tags");
    std::fs::write(m3_dir.join("tags/small.tag"), &dng2).expect("write m3 tag");

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);
    let mut app = LauncherApp::new(dir.clone(), None, Some(LauncherTheme::Dark), None);
    app.apply_active_theme(&ctx);
    app.ballistic_bin = None;
    assert!(app.can_launch_ballistic(Game::Myth2).is_err());
    assert!(app.can_launch_ballistic(Game::Myth3).is_err());
    assert!(app.can_launch_ballistic(Game::Tfl).is_err());

    app.folders
        .set_dir(&dir, Game::Myth2, &m2_dir)
        .expect("set m2 dir");
    app.folders
        .set_dir(&dir, Game::Myth3, &m3_dir)
        .expect("set m3 dir");
    assert!(
        app.can_launch_ballistic(Game::Myth2)
            .unwrap_err()
            .contains("mandrake-ballistic")
    );

    let mut games_texts = Vec::new();
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            app.render_games_tab(ui);
        });
    });
    for clipped in &out.shapes {
        collect_shape_texts(&clipped.shape, &mut games_texts);
    }
    out.textures_delta.clear();
    assert!(
        games_texts
            .iter()
            .any(|t| t.contains("Open Ballistic Studio")),
        "Games & Folders missing Open Ballistic Studio: {games_texts:?}"
    );
    assert!(
        games_texts
            .iter()
            .any(|t| t.contains("Open Ballistic Editor")),
        "Games & Folders missing Open Ballistic Editor: {games_texts:?}"
    );

    let mut per_map_texts = Vec::new();
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            app.render_per_map_tab(ui);
        });
    });
    for clipped in &out.shapes {
        collect_shape_texts(&clipped.shape, &mut per_map_texts);
    }
    out.textures_delta.clear();
    assert!(
        per_map_texts
            .iter()
            .any(|t| t.contains("Open Ballistic Preset Studio")),
        "Per-Map Options missing Open Ballistic Preset Studio: {per_map_texts:?}"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let args_log = dir.join("ballistic-args.log");
        let fake_ballistic = dir.join("fake-ballistic.sh");
        std::fs::write(
            &fake_ballistic,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\n",
                args_log.display()
            ),
        )
        .expect("write fake ballistic script");
        std::fs::set_permissions(&fake_ballistic, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake ballistic");

        app.ballistic_bin = Some(fake_ballistic);
        assert!(app.can_launch_ballistic(Game::Myth2).is_ok());
        assert!(app.can_launch_ballistic(Game::Myth3).is_ok());

        let sample_plugin = m2_dir.join("plugins").join("SampleMapset");
        let mut notice = crate::plugins_tab::PluginsTabNotice {
            status: None,
            error: None,
            catalog_changed: false,
            open_in_ballistic: Some((Game::Myth2, sample_plugin.clone())),
        };
        app.apply_plugins_notice(std::mem::replace(
            &mut notice,
            crate::plugins_tab::PluginsTabNotice {
                status: None,
                error: None,
                catalog_changed: false,
                open_in_ballistic: None,
            },
        ));
        assert!(app.error_notice.is_none());
        assert!(
            app.status_notice
                .as_deref()
                .is_some_and(|s| s.contains("SampleMapset") && s.contains("Ballistic Studio"))
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !args_log.is_file() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let logged: Vec<String> = std::fs::read_to_string(&args_log)
            .expect("read logged ballistic args")
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            logged,
            vec![
                "--game".to_owned(),
                "myth2".to_owned(),
                "--m2-data".to_owned(),
                m2_dir.to_string_lossy().into_owned(),
                "--m3-data".to_owned(),
                m3_dir.to_string_lossy().into_owned(),
                "--theme".to_owned(),
                "dark".to_owned(),
                "--plugin".to_owned(),
                sample_plugin.to_string_lossy().into_owned(),
            ]
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn join_invite_modal_and_replay_film_quick_launch_leave_extra_args_untouched() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-quick-launch-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let m2_dir = dir.join("myth2");
    let tfl_dir = dir.join("tfl");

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
    std::fs::create_dir_all(m2_dir.join("recordings")).expect("create m2 recordings");
    std::fs::write(m2_dir.join("tags/small install"), &dng2).expect("write m2 tag");
    write_required_myth2_patches(&m2_dir, &dng2);
    std::fs::create_dir_all(tfl_dir.join("tags/Local/RECO")).expect("create tfl reco");
    std::fs::write(tfl_dir.join("tags/TAGS.GOR"), &gor).expect("write tfl tag");

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);
    let mut app = LauncherApp::new(dir.clone(), None, Some(LauncherTheme::Dark), None);
    app.apply_active_theme(&ctx);
    app.folders
        .set_dir(&dir, Game::Myth2, &m2_dir)
        .expect("set m2 dir");
    app.folders
        .set_dir(&dir, Game::Tfl, &tfl_dir)
        .expect("set tfl dir");
    app.state.extra_args = "--vsync on".to_owned();
    app.save_launcher_state();

    for width in [980.0_f32, 640.0_f32, 460.0_f32] {
        app.modal = Some(ModalDialog::JoinInvite {
            input: "https://play.example.com/join/dwarves42".to_owned(),
            direct_game: Game::Tfl,
            error: None,
        });
        let mut last_output = None;
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(width, 720.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::Panel::bottom("quick_launch_footer").show(ui, |ui| {
                    app.render_footer(ui);
                });
                egui::CentralPanel::default().show(ui, |ui| {
                    app.render_advanced_tab(ui);
                });
                let inner_ctx = ui.ctx().clone();
                app.render_modals(&inner_ctx);
            });
            output.textures_delta.clear();
            last_output = Some(output);
        }
        let output = last_output.expect("rendered frame");
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            assert!(
                clipped.clip_rect.right() <= width + 1.0,
                "footer or Join Invite modal overflowed width {width}: {:?}",
                clipped.clip_rect
            );
            collect_shape_texts(&clipped.shape, &mut texts);
        }
        for expected in [
            "Join Invite...",
            "Replay Film...",
            "Report a Bug",
            "Join Multiplayer Invite",
            "Confirm Connection Target",
            "play.example.com",
            "dwarves42",
            "Confirm & Join",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(expected)),
                "missing `{expected}` at width {width}: {texts:?}"
            );
        }
    }

    #[cfg(unix)]
    {
        app.mandrake_bin = PathBuf::from("true");
        app.select_game(Game::Tfl);
        app.open_join_invite_modal();
        app.complete_invite_join(&ctx, Game::Myth2, "play.example.com:3456");
        assert!(app.modal.is_none());
        assert_eq!(app.state.game, Game::Myth2);
        assert_eq!(app.state.extra_args, "--vsync on");
        assert_eq!(LauncherState::load(&dir).extra_args, "--vsync on");
        let join_cli = app
            .active_launch
            .as_ref()
            .expect("active launch recorded")
            .cli_args
            .clone();
        assert!(
            join_cli
                .windows(2)
                .any(|w| w == ["--join-lobby", "play.example.com:3456"]),
            "expected --join-lobby in {join_cli:?}"
        );
        if let Some(rx) = app.running_rx.take() {
            let outcome = rx.recv().expect("receive join completion");
            assert!(outcome.success);
        }
        app.active_launch = None;

        let film_in_recordings = m2_dir.join("recordings").join("Last Recording");
        std::fs::write(&film_in_recordings, b"stub").expect("write stub film");
        app.launch_replay_film(&ctx, Game::Myth2, &film_in_recordings);
        assert_eq!(app.state.extra_args, "--vsync on");
        assert_eq!(LauncherState::load(&dir).extra_args, "--vsync on");
        let replay_cli = app
            .active_launch
            .as_ref()
            .expect("active replay launch")
            .cli_args
            .clone();
        assert!(
            replay_cli.windows(3).any(|w| {
                w[0] == "--replay"
                    && w[1] == film_in_recordings.to_string_lossy()
                    && w[2] == "--session"
            }),
            "expected --replay <path> --session in {replay_cli:?}"
        );
        if let Some(rx) = app.running_rx.take() {
            let outcome = rx.recv().expect("receive replay completion");
            assert!(outcome.success);
        }
        app.active_launch = None;

        let tfl_film = tfl_dir.join("tags/Local/RECO/LAST RECORDING");
        std::fs::write(&tfl_film, b"stub").expect("write stub tfl film");
        app.launch_replay_film(&ctx, Game::Tfl, &tfl_film);
        assert_eq!(app.state.game, Game::Tfl);
        assert_eq!(app.state.extra_args, "--vsync on");
        let tfl_replay_cli = app
            .active_launch
            .as_ref()
            .expect("active tfl replay launch")
            .cli_args
            .clone();
        assert!(
            tfl_replay_cli
                .windows(2)
                .any(|w| w[0] == "--replay" && w[1] == tfl_film.to_string_lossy()),
            "expected --replay <path> in {tfl_replay_cli:?}"
        );
        assert!(
            !tfl_replay_cli.iter().any(|a| a == "--session"),
            "TFL replay must not pass --session: {tfl_replay_cli:?}"
        );
        if let Some(rx) = app.running_rx.take() {
            let outcome = rx.recv().expect("receive tfl replay completion");
            assert!(outcome.success);
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bagrada_tab_renders_states_and_launches_across_titles_while_preserving_companion_session() {
    use crate::bagrada_api::{
        ApprovedTitle, BagradaEvent, LinkStart, RoomListing, RoomMember, StatusInstance,
        StatusRoom, WelcomeRoom, save_device_key,
    };

    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-bagrada-tab-{}",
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

    std::fs::create_dir_all(m2_dir.join("tags")).unwrap();
    std::fs::write(m2_dir.join("tags/small install"), &dng2).unwrap();
    write_required_myth2_patches(&m2_dir, &dng2);
    std::fs::create_dir_all(tfl_dir.join("tags")).unwrap();
    std::fs::write(tfl_dir.join("tags/TAGS.GOR"), &gor).unwrap();
    std::fs::create_dir_all(m3_dir.join("tags")).unwrap();
    std::fs::write(m3_dir.join("tags/small.tag"), &dng2).unwrap();

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);
    let mut app = LauncherApp::new(dir.clone(), None, Some(LauncherTheme::Dark), None);
    app.folders.set_dir(&dir, Game::Myth2, &m2_dir).unwrap();
    app.folders.set_dir(&dir, Game::Tfl, &tfl_dir).unwrap();
    app.folders.set_dir(&dir, Game::Myth3, &m3_dir).unwrap();
    app.state.extra_args = "--vsync on".to_owned();
    app.active_tab = LauncherTab::Bagrada;

    app.apply_bagrada_event(BagradaEvent::StatusUpdated {
        instances: vec![StatusInstance {
            instance_id: 3,
            api_url: Some("wss://bagrada.net/rooms/3/api".to_owned()),
            host: Some("meta.bagrada.net".to_owned()),
            port: Some(6603),
            rooms: vec![StatusRoom {
                room_id: 40,
                room_name: Some("Covenant".to_owned()),
                active: true,
                player_count: 2,
                game_count: 1,
                room_type: 1,
                requires_films: true,
                lobby_players: vec![serde_json::json!({"name": "Rabican", "game": "myth2"})],
                games: vec![serde_json::json!({
                    "name": "Preview FFA",
                    "map": "Gimble in the Wabe",
                    "mode": "Body Count",
                    "title": "myth2",
                    "host": 55,
                    "players": 2,
                    "max_players": 8
                })],
                ..Default::default()
            }],
        }],
        titles: Some(vec![ApprovedTitle {
            slug: "mandrake".to_owned(),
            name: "Mandrake".to_owned(),
            tag: "MDK".to_owned(),
            website: "https://github.com/bbeazley/mandrake".to_owned(),
            description: "Myth port".to_owned(),
        }]),
    });
    assert_eq!(app.bagrada.selected_instance_id, Some(3));
    assert_eq!(app.bagrada.selected_room_id(), Some(40));

    app.apply_bagrada_event(BagradaEvent::LinkStarted {
        title: "mandrake".to_owned(),
        prompt: LinkStart {
            device_code: "hidden_dc".to_owned(),
            user_code: "ABCD-EFGH".to_owned(),
            verify_url: "https://bagrada.net/link?code=ABCD-EFGH".to_owned(),
            expires_in: 600,
            interval: 3,
        },
    });

    for theme in [LauncherTheme::Dark, LauncherTheme::Light] {
        app.select_theme(&ctx, theme);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(980.0, 820.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                app.render_bagrada_tab(ui);
            });
        });
        out.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &out.shapes {
            collect_shape_texts(&clipped.shape, &mut texts);
        }
        for expected in [
            "Room 40 (Covenant)",
            "Ranked",
            "Films",
            "ABCD-EFGH",
            "Preview FFA",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(expected)),
                "missing `{expected}` in linking/preview render: {texts:?}"
            );
        }
    }

    save_device_key(&dir, "mandrake", "dk_test_1").unwrap();
    app.apply_bagrada_event(BagradaEvent::LinkSucceeded {
        title: "mandrake".to_owned(),
        user_id: 7,
        device_id: 1,
    });
    assert!(app.bagrada.has_linked_key);
    assert!(app.bagrada.account_card_collapsed);

    app.apply_bagrada_event(BagradaEvent::Connected {
        instance_id: 3,
        room: WelcomeRoom {
            instance_id: 3,
            room_id: 40,
            max_members: 200,
        },
        you: RoomMember {
            user_id: 7,
            name: "Alric".to_owned(),
            team: String::new(),
            game: "mandrake".to_owned(),
            tag: "MDK".to_owned(),
            primary_color: 0x3366cc,
            secondary_color: 0,
            in_game: false,
            system: false,
        },
        companion: true,
    });
    app.apply_bagrada_event(BagradaEvent::RoomSnapshot {
        members: vec![
            RoomMember {
                user_id: 12,
                name: "Dani".to_owned(),
                team: "Order".to_owned(),
                game: "tfl".to_owned(),
                tag: "TFL".to_owned(),
                primary_color: 0xcc3333,
                secondary_color: 0,
                in_game: false,
                system: false,
            },
            RoomMember {
                user_id: 99,
                name: "Connacht".to_owned(),
                team: String::new(),
                game: "myth3".to_owned(),
                tag: "M3".to_owned(),
                primary_color: 0x33aa55,
                secondary_color: 0,
                in_game: true,
                system: false,
            },
        ],
        listings: vec![
            RoomListing {
                host: 12,
                title: "tfl".to_owned(),
                name: "TFL Bagrada Co-op".to_owned(),
                map: "Across the Gjol".to_owned(),
                mode: "Co-op".to_owned(),
                players: 2,
                max_players: 4,
                in_progress: false,
                joinable: true,
                ..Default::default()
            },
            RoomListing {
                host: 99,
                title: "myth3".to_owned(),
                name: "Wolf Age Clash".to_owned(),
                map: "River of Blood".to_owned(),
                mode: "Body Count".to_owned(),
                players: 4,
                max_players: 8,
                in_progress: false,
                joinable: true,
                ..Default::default()
            },
        ],
    });
    app.apply_bagrada_event(BagradaEvent::ChatReceived {
        from: 12,
        name: "Dani".to_owned(),
        text: "hosting TFL now!".to_owned(),
    });
    app.apply_bagrada_event(BagradaEvent::WhisperReceived {
        from: 99,
        name: "Connacht".to_owned(),
        text: "myth 3 next?".to_owned(),
    });
    app.bagrada.selected_member_id = Some(12);
    app.bagrada.whisper_mode = true;

    for collapsed in [true, false] {
        app.bagrada.account_card_collapsed = collapsed;
        for width in [980.0_f32, 640.0_f32] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(width, 960.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        app.render_bagrada_tab(ui);
                    });
                });
            });
            out.textures_delta.clear();
            let mut texts = Vec::new();
            for clipped in &out.shapes {
                assert!(
                    clipped.clip_rect.right() <= width + 1.0,
                    "Bagrada tab (collapsed={collapsed}) overflowed width {width}: {:?}",
                    clipped.clip_rect
                );
                collect_shape_texts(&clipped.shape, &mut texts);
            }
            let expected_companion = if collapsed {
                "Companion mode"
            } else {
                "Companion mode (following active Myth client)"
            };
            for expected in [
                expected_companion,
                "TFL Bagrada Co-op",
                "Wolf Age Clash",
                "hosting TFL now!",
                "[whisper from Connacht]:",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(expected)),
                    "missing `{expected}` (collapsed={collapsed}) at width {width}: {texts:?}"
                );
            }
        }
    }

    #[cfg(unix)]
    {
        use crate::bagrada_api::build_metaserver_join_args;

        app.mandrake_bin = PathBuf::from("true");
        app.select_game(Game::Myth2);
        let tfl_join_args = build_metaserver_join_args(40, Some(12), Some("TFL Bagrada Co-op"));
        app.launch_bagrada_metaserver_game(&ctx, Game::Tfl, &tfl_join_args);
        assert_eq!(app.state.game, Game::Tfl);
        assert_eq!(app.state.extra_args, "--vsync on");
        assert!(
            app.bagrada.is_connected(),
            "Bagrada room connection must remain active in companion mode during game launch"
        );
        let cli_args = app
            .active_launch
            .as_ref()
            .expect("active TFL metaserver launch")
            .cli_args
            .clone();
        assert!(
            cli_args.windows(6).any(|w| w
                == [
                    "--metaserver-room",
                    "40",
                    "--metaserver-join-host",
                    "12",
                    "--metaserver-join-game",
                    "TFL Bagrada Co-op"
                ]),
            "expected metaserver join flags in {cli_args:?}"
        );
        if let Some(rx) = app.running_rx.take() {
            let outcome = rx.recv().expect("receive TFL completion");
            assert!(outcome.success);
        }
        app.active_launch = None;
    }

    app.apply_bagrada_event(BagradaEvent::KeyRevoked {
        title: "mandrake".to_owned(),
        message: "Device key was revoked".to_owned(),
    });
    assert!(!app.bagrada.is_connected());
    assert!(!app.bagrada.account_card_collapsed);

    let _ = std::fs::remove_dir_all(&dir);
}

fn collect_shape_text_entries(
    shape: &egui::epaint::Shape,
    out: &mut Vec<(String, egui::Pos2, egui::Vec2, f32)>,
) {
    match shape {
        egui::epaint::Shape::Text(text) => {
            let row_h = text
                .galley
                .rows
                .first()
                .map_or(text.galley.size().y, |r| r.rect().height());
            out.push((
                text.galley.text().to_owned(),
                text.pos,
                text.galley.size(),
                row_h,
            ));
        }
        egui::epaint::Shape::Vec(shapes) => {
            for child in shapes {
                collect_shape_text_entries(child, out);
            }
        }
        _ => {}
    }
}

#[test]
fn bagrada_account_card_minimize_expand_persistence_auto_transitions_and_chat_readability() {
    use crate::bagrada_api::{
        ApprovedTitle, BagradaCommand, BagradaEvent, BagradaWorkerHandle, LinkStart, RoomMember,
        WelcomeRoom, delete_device_key, save_device_key,
    };

    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-bagrada-minimize-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let run_bagrada_frame =
        |ctx: &egui::Context, app: &mut LauncherApp, width: f32, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(width, 920.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        app.render_bagrada_tab(ui);
                    });
                });
            });
            out.textures_delta.clear();
            let mut entries = Vec::new();
            for clipped in &out.shapes {
                assert!(
                    clipped.clip_rect.right() <= width + 1.0,
                    "Bagrada tab overflowed width {width}: {:?}",
                    clipped.clip_rect
                );
                collect_shape_text_entries(&clipped.shape, &mut entries);
            }
            entries
        };

    let click_label = |ctx: &egui::Context, app: &mut LauncherApp, width: f32, needle: &str| {
        let entries = run_bagrada_frame(ctx, app, width, Vec::new());
        let (_, pos, size, _) = entries
            .iter()
            .find(|(t, _, _, _)| t == needle || t.contains(needle))
            .unwrap_or_else(|| panic!("label `{needle}` not found in {entries:?}"));
        let center = *pos + *size * 0.5;
        run_bagrada_frame(
            ctx,
            app,
            width,
            vec![
                egui::Event::PointerMoved(center),
                egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        run_bagrada_frame(
            ctx,
            app,
            width,
            vec![egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
    };

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);
    let mut unlinked_app = LauncherApp::new(dir.clone(), None, Some(LauncherTheme::Dark), None);
    assert!(!unlinked_app.bagrada.has_linked_key);
    assert!(!unlinked_app.bagrada.account_card_collapsed);
    assert_eq!(unlinked_app.state.bagrada_account_collapsed, None);

    let entries = run_bagrada_frame(&ctx, &mut unlinked_app, 980.0, Vec::new());
    assert!(
        entries
            .iter()
            .any(|(t, _, _, _)| t == "▾ Account Link & Room Connection")
    );
    assert!(entries.iter().any(|(t, _, _, _)| t == "Minimize"));
    assert!(
        entries
            .iter()
            .any(|(t, _, _, _)| t.contains("Link your Bagrada account via device code"))
    );

    let (mock_worker, cmd_rx, _event_tx) = BagradaWorkerHandle::mock_channels();
    unlinked_app.bagrada.worker = Some(mock_worker);
    click_label(&ctx, &mut unlinked_app, 980.0, "Minimize");
    assert!(unlinked_app.bagrada.account_card_collapsed);
    assert_eq!(
        LauncherState::load(&dir).bagrada_account_collapsed,
        Some(true)
    );
    let min_unlinked = run_bagrada_frame(&ctx, &mut unlinked_app, 640.0, Vec::new());
    assert!(
        min_unlinked
            .iter()
            .any(|(t, _, _, _)| t == "▸ Account Link & Room Connection")
    );
    assert!(
        min_unlinked
            .iter()
            .any(|(t, _, _, _)| t == "Not linked (mandrake)")
    );
    assert!(
        min_unlinked
            .iter()
            .any(|(t, _, _, _)| t == "Link Account...")
    );
    assert!(
        !min_unlinked
            .iter()
            .any(|(t, _, _, _)| t.contains("Link your Bagrada account via device code"))
    );

    click_label(&ctx, &mut unlinked_app, 980.0, "Link Account...");
    assert!(
        !unlinked_app.bagrada.account_card_collapsed,
        "clicking Link Account... from minimized bar must auto-expand the card"
    );
    assert!(matches!(
        cmd_rx.try_recv(),
        Ok(BagradaCommand::StartLink { .. })
    ));

    unlinked_app.state.bagrada_account_collapsed = None;
    unlinked_app.save_launcher_state();
    assert_eq!(LauncherState::load(&dir).bagrada_account_collapsed, None);
    drop(unlinked_app);

    save_device_key(&dir, "mandrake", "dk_linked_startup").unwrap();
    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);
    let mut app = LauncherApp::new(dir.clone(), None, Some(LauncherTheme::Dark), None);
    assert!(app.bagrada.has_linked_key);
    assert!(
        app.bagrada.account_card_collapsed,
        "linked install with bagrada_account_collapsed=None must default to minimized"
    );

    let (mock_worker, cmd_rx, _event_tx) = BagradaWorkerHandle::mock_channels();
    app.bagrada.worker = Some(mock_worker);
    app.bagrada.approved_titles = vec![
        ApprovedTitle {
            slug: "mandrake".to_owned(),
            name: "Mandrake".to_owned(),
            tag: "MDK".to_owned(),
            website: String::new(),
            description: "Myth port".to_owned(),
        },
        ApprovedTitle {
            slug: "bagrada-cli".to_owned(),
            name: "Bagrada CLI".to_owned(),
            tag: "CLI".to_owned(),
            website: String::new(),
            description: "Terminal client".to_owned(),
        },
    ];

    for width in [980.0_f32, 640.0_f32] {
        let min_entries = run_bagrada_frame(&ctx, &mut app, width, Vec::new());
        assert!(
            min_entries
                .iter()
                .any(|(t, _, _, _)| t == "▸ Account Link & Room Connection")
        );
        assert!(
            min_entries
                .iter()
                .any(|(t, _, _, _)| t == "Linked (mandrake)")
        );
        assert!(
            min_entries
                .iter()
                .any(|(t, _, _, _)| t == "Connect Room Chat")
        );
        assert!(min_entries.iter().any(|(t, _, _, _)| t == "Expand"));
        assert!(!min_entries.iter().any(|(t, _, _, _)| t == "Unlink"));
    }
    click_label(&ctx, &mut app, 980.0, "Connect Room Chat");
    assert!(
        app.bagrada.account_card_collapsed,
        "Connect Room Chat from minimized bar keeps the card minimized"
    );
    assert!(matches!(
        cmd_rx.try_recv(),
        Ok(BagradaCommand::ConnectRoom { .. })
    ));

    app.apply_bagrada_event(BagradaEvent::Connecting {
        instance_id: Some(3),
    });
    for width in [980.0_f32, 640.0_f32] {
        let connecting_entries = run_bagrada_frame(&ctx, &mut app, width, Vec::new());
        assert!(
            connecting_entries
                .iter()
                .any(|(t, _, _, _)| t.contains("Connecting (#3)..."))
        );
        assert!(
            connecting_entries
                .iter()
                .any(|(t, _, _, _)| t == "Disconnect")
        );
    }
    app.apply_bagrada_event(BagradaEvent::Reconnecting {
        in_seconds: 4,
        reason: "temporary socket timeout while migrating room instance".to_owned(),
    });
    for width in [980.0_f32, 640.0_f32] {
        let reconnecting_entries = run_bagrada_frame(&ctx, &mut app, width, Vec::new());
        assert!(
            reconnecting_entries
                .iter()
                .any(|(t, _, _, _)| t.contains("Reconnecting in 4s"))
        );
    }
    click_label(&ctx, &mut app, 980.0, "Disconnect");
    assert!(matches!(cmd_rx.try_recv(), Ok(BagradaCommand::Disconnect)));

    click_label(&ctx, &mut app, 980.0, "▸ Account Link & Room Connection");
    assert!(!app.bagrada.account_card_collapsed);
    assert_eq!(
        LauncherState::load(&dir).bagrada_account_collapsed,
        Some(false)
    );
    let reloaded_expanded = LauncherApp::new(dir.clone(), None, Some(LauncherTheme::Dark), None);
    assert!(reloaded_expanded.bagrada.has_linked_key);
    assert!(
        !reloaded_expanded.bagrada.account_card_collapsed,
        "persisted bagrada_account_collapsed=false must keep card expanded on startup"
    );
    drop(reloaded_expanded);

    app.apply_bagrada_event(BagradaEvent::LinkSucceeded {
        title: "mandrake".to_owned(),
        user_id: 42,
        device_id: 2,
    });
    assert!(app.bagrada.account_card_collapsed);
    assert_eq!(
        LauncherState::load(&dir).bagrada_account_collapsed,
        Some(true)
    );

    app.apply_bagrada_event(BagradaEvent::LinkStarted {
        title: "mandrake".to_owned(),
        prompt: LinkStart {
            device_code: "dc_secret".to_owned(),
            user_code: "WXYZ-1234".to_owned(),
            verify_url: "https://bagrada.net/link".to_owned(),
            expires_in: 300,
            interval: 2,
        },
    });
    assert!(!app.bagrada.account_card_collapsed);

    app.set_bagrada_account_collapsed(true);
    assert!(app.bagrada.account_card_collapsed);
    app.apply_bagrada_event(BagradaEvent::Disconnected {
        reason: Some("Kicked from room".to_owned()),
        will_reconnect: false,
    });
    assert!(!app.bagrada.account_card_collapsed);

    app.set_bagrada_account_collapsed(true);
    assert!(app.bagrada.account_card_collapsed);
    delete_device_key(&dir, "mandrake").unwrap();
    app.apply_bagrada_event(BagradaEvent::LinkFailed(
        "Title `mandrake` is not yet registered".to_owned(),
    ));
    assert!(!app.bagrada.account_card_collapsed);
    assert!(app.bagrada.force_open_api_settings);

    let err_entries = run_bagrada_frame(&ctx, &mut app, 980.0, Vec::new());
    assert!(
        !app.bagrada.force_open_api_settings,
        "one-shot force_open_api_settings flag must clear once rendered"
    );
    assert!(
        err_entries
            .iter()
            .any(|(t, _, _, _)| t.contains("Title `mandrake` is not yet registered"))
    );
    assert!(
        err_entries
            .iter()
            .any(|(t, _, _, _)| t == "Approved Titles:"),
        "API Settings CollapsingHeader must auto-open on LinkFailed so Approved Titles are visible: {err_entries:?}"
    );
    assert!(
        err_entries
            .iter()
            .any(|(t, _, _, _)| t == "[CLI] bagrada-cli")
    );

    app.apply_bagrada_event(BagradaEvent::Connected {
        instance_id: 3,
        room: WelcomeRoom {
            instance_id: 3,
            room_id: 40,
            max_members: 200,
        },
        you: RoomMember {
            user_id: 42,
            name: "Alric".to_owned(),
            team: String::new(),
            game: "myth2".to_owned(),
            tag: "M2".to_owned(),
            primary_color: 0x3366cc,
            secondary_color: 0,
            in_game: false,
            system: false,
        },
        companion: false,
    });
    app.apply_bagrada_event(BagradaEvent::MemberUpsert(RoomMember {
        user_id: 77,
        name: "Soulblighter".to_owned(),
        team: "Fallen".to_owned(),
        game: "myth2".to_owned(),
        tag: "M2".to_owned(),
        primary_color: 0x992222,
        secondary_color: 0,
        in_game: false,
        system: false,
    }));
    app.apply_bagrada_event(BagradaEvent::ChatReceived {
        from: 77,
        name: "Soulblighter".to_owned(),
        text: "Anyone up for Gimble in the Wabe or Clash in the Cloudspine tonight? Hosting a 16-player FFA shortly!".to_owned(),
    });
    app.apply_bagrada_event(BagradaEvent::NoticeReceived {
        text: "Welcome to Bagrada Room 40.".to_owned(),
    });
    app.set_bagrada_account_collapsed(true);

    for width in [980.0_f32, 640.0_f32] {
        let chat_entries = run_bagrada_frame(&ctx, &mut app, width, Vec::new());
        let (_, _, chat_size, chat_row_h) = chat_entries
            .iter()
            .find(|(t, _, _, _)| {
                t.starts_with("Soulblighter: ") && t.contains("Clash in the Cloudspine")
            })
            .unwrap_or_else(|| {
                panic!("expected single LayoutJob chat galley at width {width}: {chat_entries:?}")
            });
        assert!(
            *chat_row_h >= 13.0,
            "chat line row height should be readable body size (>= 13pt), got {chat_row_h}"
        );
        assert!(
            chat_size.x <= width,
            "wrapped chat galley width ({}) must fit inside viewport ({width})",
            chat_size.x
        );

        let (_, _, _, member_row_h) = chat_entries
            .iter()
            .find(|(t, _, _, _)| t == "Soulblighter")
            .expect("member name rendered");
        assert!(
            *member_row_h >= 13.0,
            "member name row height should be readable body size (>= 13pt), got {member_row_h}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn server_tab_ordering_capture_filenames_and_render_in_dark_and_light() {
    let bagrada_pos = LauncherTab::ALL
        .iter()
        .position(|&t| t == LauncherTab::Bagrada)
        .expect("Bagrada tab present");
    let server_pos = LauncherTab::ALL
        .iter()
        .position(|&t| t == LauncherTab::Server)
        .expect("Server tab present");
    let advanced_pos = LauncherTab::ALL
        .iter()
        .position(|&t| t == LauncherTab::Advanced)
        .expect("Advanced tab present");
    assert_eq!(server_pos, bagrada_pos + 1);
    assert_eq!(advanced_pos, server_pos + 1);

    let filenames: std::collections::BTreeSet<&str> = LauncherTab::ALL
        .iter()
        .map(|t| t.capture_filename())
        .collect();
    assert_eq!(filenames.len(), LauncherTab::ALL.len());

    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-server-tab-render-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    app.active_tab = LauncherTab::Server;

    for theme in [LauncherTheme::Dark, LauncherTheme::Light] {
        let ctx = egui::Context::default();
        LauncherApp::configure_style(&ctx);
        app.active_theme = theme;
        app.apply_active_theme(&ctx);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(980.0, 720.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            egui::Panel::top("server_tab_test_header").show(ui, |ui| {
                app.render_header(ui);
            });
            egui::CentralPanel::default().show(ui, |ui| {
                app.render_server_tab(ui);
            });
        });
        assert!(!output.shapes.is_empty());
        output.textures_delta.clear();
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn join_running_server_switches_game_and_passes_loopback_args_without_mutating_extra_args() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-join-server-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let m2_dir = dir.join("myth2");
    std::fs::create_dir_all(m2_dir.join("tags")).expect("create m2 tags");
    let mut dng2 = vec![0u8; 128];
    dng2[0..2].copy_from_slice(&2u16.to_be_bytes());
    dng2[124..128].copy_from_slice(b"dng2");
    std::fs::write(m2_dir.join("tags/small install"), &dng2).expect("write m2 tag");
    write_required_myth2_patches(&m2_dir, &dng2);

    let fake_server = dir.join("fake-server.sh");
    std::fs::write(&fake_server, "#!/bin/sh\nsleep 30\n").expect("write fake server");
    let fake_mandrake = dir.join("fake-mandrake.sh");
    std::fs::write(&fake_mandrake, "#!/bin/sh\nexit 0\n").expect("write fake mandrake");

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    app.mandrake_bin = PathBuf::from("/bin/sh");
    app.folders
        .set_dir(&dir, Game::Myth2, &m2_dir)
        .expect("set m2 dir");
    app.state.game = Game::Tfl;
    app.state.extra_args = "--vsync on".to_owned();

    app.server_process
        .start(
            Path::new("/bin/sh"),
            &fake_server,
            Game::Myth2,
            3477,
            "arena-pw".to_owned(),
            None,
        )
        .expect("start fake server");

    let ctx = egui::Context::default();
    app.join_running_server(&ctx);

    assert_eq!(app.state.game, Game::Myth2);
    assert_eq!(app.state.extra_args, "--vsync on");
    let active = app.active_launch.as_ref().expect("active launch recorded");
    assert_eq!(active.game, Game::Myth2);
    assert!(
        active
            .cli_args
            .windows(2)
            .any(|w| w == ["--join-lobby", "127.0.0.1:3477"]),
        "expected --join-lobby 127.0.0.1:3477 in {:?}",
        active.cli_args
    );
    assert!(
        active
            .cli_args
            .windows(2)
            .any(|w| w == ["--net-password", "arena-pw"]),
        "expected --net-password arena-pw in {:?}",
        active.cli_args
    );

    if let Some(rx) = app.running_rx.take() {
        let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
    }
    app.server_process.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn up_to_date_reinstall_repair_flow_and_missing_server_ui_and_running_guard() {
    let dir = std::env::temp_dir().join(format!(
        "mandrake-launcher-uptodate-repair-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");

    let mut app = LauncherApp::new(dir.clone(), None, None, None);
    let release = sample_release_info();
    let loc = InstallLocation {
        install_root: dir.join("install"),
        launcher_exe: dir.join("install/mandrake-launcher"),
        is_macos_bundle: false,
    };

    app.update_modal = Some(UpdateModalState {
        phase: UpdatePhase::Checking,
        target: ReleaseTarget {
            os: "linux",
            arch: "x86_64",
        },
        open: true,
    });
    app.apply_update_event(UpdateWorkerEvent::CheckCompleted(Ok(Box::new(
        UpdateCheckOutcome {
            release: release.clone(),
            is_newer: false,
            install_check: Some(Ok(loc.clone())),
        },
    ))));
    assert!(matches!(
        app.update_modal.as_ref().map(|m| &m.phase),
        Some(UpdatePhase::UpToDate {
            install_check: Ok(_),
            ..
        })
    ));

    let (_tx_game, rx_game) = mpsc::channel();
    app.running_rx = Some(rx_game);
    app.start_update_install(None);
    assert!(
        matches!(
            app.update_modal.as_ref().map(|m| &m.phase),
            Some(UpdatePhase::UpToDate { .. })
        ),
        "reinstall must not start while a game session is running"
    );
    app.running_rx = None;

    let ctx = egui::Context::default();
    LauncherApp::configure_style(&ctx);
    fn render_texts(ctx: &egui::Context, mut f: impl FnMut(&mut egui::Ui)) -> Vec<String> {
        let mut texts = Vec::new();
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(980.0, 720.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, &mut f);
            texts.clear();
            for clipped in &output.shapes {
                collect_shape_texts(&clipped.shape, &mut texts);
            }
            output.textures_delta.clear();
        }
        texts
    }

    app.server_bin = None;
    app.ballistic_bin = Some(PathBuf::from("/opt/mandrake/mandrake-ballistic"));
    let texts = render_texts(&ctx, |ui| {
        app.render_update_modal(ui.ctx());
    });
    assert!(
        texts
            .iter()
            .any(|t| t.contains("mandrake-server is missing")),
        "expected missing mandrake-server warning in {texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Reinstall / Repair v0.2.0")),
        "expected prominent repair button in {texts:?}"
    );

    let server_texts = render_texts(&ctx, |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            app.render_server_tab(ui);
        });
    });
    assert!(
        server_texts
            .iter()
            .any(|t| t.contains("Check / Repair Install")),
        "expected Check / Repair Install button on server tab in {server_texts:?}"
    );

    app.server_bin = Some(PathBuf::from("/opt/mandrake/mandrake-server"));
    let clean_texts = render_texts(&ctx, |ui| {
        app.render_update_modal(ui.ctx());
    });
    assert!(
        !clean_texts.iter().any(|t| t.contains("is missing")),
        "no missing-binary warning when companions are present: {clean_texts:?}"
    );
    assert!(
        clean_texts.iter().any(|t| t == "Reinstall"),
        "expected subtle Reinstall button when up to date: {clean_texts:?}"
    );

    let mut no_sums = release.clone();
    no_sums.checksums_asset = None;
    app.update_modal = Some(UpdateModalState {
        phase: UpdatePhase::UpToDate {
            release: no_sums,
            install_check: Ok(loc.clone()),
        },
        target: ReleaseTarget {
            os: "linux",
            arch: "x86_64",
        },
        open: true,
    });
    app.start_update_install(None);
    assert!(
        matches!(
            app.update_modal.as_ref().map(|m| &m.phase),
            Some(UpdatePhase::UpToDate { .. })
        ),
        "reinstall must refuse release without SHA256SUMS.txt"
    );

    let mut local_release = release.clone();
    if let Some(asset) = local_release.asset.as_mut() {
        asset.download_url = "http://127.0.0.1:1/mandrake-v0.2.0-linux-x86_64.tar.gz".to_owned();
    }
    if let Some(sums) = local_release.checksums_asset.as_mut() {
        sums.download_url = "http://127.0.0.1:1/SHA256SUMS.txt".to_owned();
    }
    app.update_modal = Some(UpdateModalState {
        phase: UpdatePhase::UpToDate {
            release: local_release,
            install_check: Ok(loc.clone()),
        },
        target: ReleaseTarget {
            os: "linux",
            arch: "x86_64",
        },
        open: true,
    });
    app.start_update_install(None);
    assert!(matches!(
        app.update_modal.as_ref().map(|m| &m.phase),
        Some(UpdatePhase::Downloading { .. })
    ));
    app.update_rx = None;

    app.apply_update_event(UpdateWorkerEvent::Verifying);
    assert!(matches!(
        app.update_modal.as_ref().map(|m| &m.phase),
        Some(UpdatePhase::Verifying { .. })
    ));
    app.apply_update_event(UpdateWorkerEvent::Installing);
    assert!(matches!(
        app.update_modal.as_ref().map(|m| &m.phase),
        Some(UpdatePhase::Installing { .. })
    ));
    app.apply_update_event(UpdateWorkerEvent::InstallCompleted(Ok(InstallOutcome {
        launcher_exe: loc.launcher_exe,
        is_macos_bundle: false,
        updated_files: vec!["mandrake-launcher".to_owned(), "mandrake-server".to_owned()],
    })));
    assert!(matches!(
        app.update_modal.as_ref().map(|m| &m.phase),
        Some(UpdatePhase::Installed { .. })
    ));

    let _ = std::fs::remove_dir_all(&dir);
}
