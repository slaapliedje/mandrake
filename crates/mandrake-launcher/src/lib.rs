pub mod app;
pub mod bagrada_api;
pub mod bug_report;
pub mod controls;
pub mod folders;
pub mod invite_join;
pub mod launch;
pub mod launcher_state;
pub mod m3_in_m2;
pub mod mod_install;
pub mod os_integration;
pub mod per_map;
pub mod plugins_tab;
pub mod png_out;
pub mod presets;
pub mod presets_sync;
pub mod server_host;
pub mod tfl_sprite_cache;
pub mod theme;
pub mod toml_patch;
pub mod updater;
pub mod uri_register;
pub mod user_dirs;
pub mod zip_extract;

use std::path::PathBuf;

use crate::app::LauncherApp;
use crate::launcher_state::{LauncherState, clamp_launcher_scale_pct, parse_launcher_scale_str};
use crate::theme::LauncherTheme;

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.2} GB", b / GB)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LauncherCli {
    pub config_dir: Option<PathBuf>,
    pub capture_tabs_dir: Option<PathBuf>,
    pub theme: Option<LauncherTheme>,
    pub scale_pct: Option<u16>,
    pub report_crash: Option<PathBuf>,
}

pub fn initial_viewport_size(scale_pct: u16) -> [f32; 2] {
    let s = f32::from(clamp_launcher_scale_pct(scale_pct)) / 100.0;
    if s > 1.0 {
        [(980.0 * s).min(1440.0), (720.0 * s).min(960.0)]
    } else {
        [980.0, 720.0]
    }
}

pub fn parse_cli(args: impl IntoIterator<Item = String>) -> Result<LauncherCli, String> {
    let mut cli = LauncherCli::default();
    let mut iter = args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--config-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--config-dir requires a path".to_owned())?;
                cli.config_dir = Some(PathBuf::from(val));
            }
            "--capture-tabs" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--capture-tabs requires an output directory".to_owned())?;
                cli.capture_tabs_dir = Some(PathBuf::from(val));
            }
            "--theme" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--theme requires system, light, or dark".to_owned())?;
                cli.theme = Some(LauncherTheme::parse(&val).ok_or_else(|| {
                    format!("Invalid --theme value `{val}` (expected system, light, or dark)")
                })?);
            }
            "--scale" => {
                let val = iter.next().ok_or_else(|| {
                    "--scale requires a scale percentage (75%–200%) or factor (0.75–2.0)".to_owned()
                })?;
                cli.scale_pct = Some(parse_launcher_scale_str(&val).ok_or_else(|| {
                    format!("Invalid --scale value `{val}` (expected 75%–200% or 0.75–2.0)")
                })?);
            }
            "--report-crash" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--report-crash requires a pending report path".to_owned())?;
                cli.report_crash = Some(PathBuf::from(val));
            }
            "-h" | "--help" => {
                return Err(
                    "Usage: mandrake-launcher [--config-dir DIR] [--capture-tabs DIR] [--theme system|light|dark] [--scale PCT] [--report-crash PATH]"
                        .to_owned(),
                );
            }
            other => {
                return Err(format!("Unknown argument: {other}"));
            }
        }
    }
    Ok(cli)
}

pub fn run() -> Result<(), String> {
    updater::cleanup_stale_backups_for_current_exe();
    let cli = parse_cli(std::env::args())?;
    let config_dir = cli
        .config_dir
        .or_else(user_dirs::resolve_config_dir)
        .ok_or_else(|| "Cannot determine configuration directory".to_owned())?;

    let initial_scale_pct = clamp_launcher_scale_pct(
        cli.scale_pct
            .unwrap_or_else(|| LauncherState::load(&config_dir).ui_scale_pct),
    );
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Mandrake Launcher")
            .with_inner_size(initial_viewport_size(initial_scale_pct))
            .with_min_inner_size([640.0, 480.0]),
        ..Default::default()
    };

    let capture_dir = cli.capture_tabs_dir;
    let theme_override = cli.theme;
    let scale_override = cli.scale_pct;
    let report_crash = cli.report_crash;
    eframe::run_native(
        "Mandrake Launcher",
        options,
        Box::new(move |cc| {
            LauncherApp::configure_style(&cc.egui_ctx);
            let is_capture = capture_dir.is_some();
            let mut app = LauncherApp::new(config_dir, capture_dir, theme_override, scale_override);
            app.apply_active_theme(&cc.egui_ctx);
            app.apply_active_scale(&cc.egui_ctx);
            if let Some(pending_path) = report_crash {
                app.open_pending_crash_report(&pending_path);
            }
            if !is_capture && app.check_updates_on_startup() {
                app.start_silent_update_check(&cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| format!("Launcher UI error: {e}"))
}
