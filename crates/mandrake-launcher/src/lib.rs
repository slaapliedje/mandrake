pub mod app;
pub mod bug_report;
pub mod controls;
pub mod folders;
pub mod launch;
pub mod launcher_state;
pub mod mod_install;
pub mod os_integration;
pub mod per_map;
pub mod plugins_tab;
pub mod png_out;
pub mod presets;
pub mod tfl_sprite_cache;
pub mod theme;
pub mod toml_patch;
pub mod user_dirs;
pub mod zip_extract;

use std::path::PathBuf;

use crate::app::LauncherApp;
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
    pub report_crash: Option<PathBuf>,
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
            "--report-crash" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--report-crash requires a pending report path".to_owned())?;
                cli.report_crash = Some(PathBuf::from(val));
            }
            "-h" | "--help" => {
                return Err(
                    "Usage: mandrake-launcher [--config-dir DIR] [--capture-tabs DIR] [--theme system|light|dark] [--report-crash PATH]"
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
    let cli = parse_cli(std::env::args())?;
    let config_dir = cli
        .config_dir
        .or_else(user_dirs::resolve_config_dir)
        .ok_or_else(|| "Cannot determine configuration directory".to_owned())?;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Mandrake Launcher")
            .with_inner_size([980.0, 720.0])
            .with_min_inner_size([780.0, 560.0]),
        ..Default::default()
    };

    let capture_dir = cli.capture_tabs_dir;
    let theme_override = cli.theme;
    let report_crash = cli.report_crash;
    eframe::run_native(
        "Mandrake Launcher",
        options,
        Box::new(move |cc| {
            LauncherApp::configure_style(&cc.egui_ctx);
            let mut app = LauncherApp::new(config_dir, capture_dir, theme_override);
            app.apply_active_theme(&cc.egui_ctx);
            if let Some(pending_path) = report_crash {
                app.open_pending_crash_report(&pending_path);
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| format!("Launcher UI error: {e}"))
}
