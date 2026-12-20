pub mod app;
pub mod camera;
pub mod catalog;
pub mod colormap_paint;
pub mod data_dir;
pub mod defaults;
pub mod importers;
pub mod launch;
pub mod lightmap_bake;
pub mod m2_studio;
pub mod m2_target;
pub mod map_actions;
pub use map_actions as map_actions_ui;
pub mod map_linter;
pub mod map_script;
pub mod mesh_edit;
pub mod mesh_editor;
pub mod mesh_header_editor;
pub mod os_dialog;
pub mod overlays;
pub mod picking;
pub mod project;
pub mod scene;
pub mod tag_editors;
pub mod theme;
pub mod txst_editor;
pub mod undo;
pub mod viewport;

use std::path::PathBuf;

use crate::app::BallisticApp;
use crate::theme::{BallisticTheme, EditorGame};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BallisticCli {
    pub game: Option<EditorGame>,
    pub m3_data: Option<PathBuf>,
    pub m2_data: Option<PathBuf>,
    pub m2_target: bool,
    pub plugin: Option<PathBuf>,
    pub theme: Option<BallisticTheme>,
    pub capture_ui_dir: Option<PathBuf>,
}

pub fn parse_cli(args: impl IntoIterator<Item = String>) -> Result<BallisticCli, String> {
    let mut cli = BallisticCli::default();
    let mut iter = args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--game" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--game requires myth2 or myth3".to_owned())?;
                cli.game = Some(EditorGame::parse(&val).ok_or_else(|| {
                    format!("Invalid --game value `{val}` (expected myth2 or myth3)")
                })?);
            }
            "--m3-data" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--m3-data requires a directory path".to_owned())?;
                cli.m3_data = Some(PathBuf::from(val));
            }
            "--m2-data" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--m2-data requires a directory path".to_owned())?;
                cli.m2_data = Some(PathBuf::from(val));
            }
            "--m2-target" => {
                cli.m2_target = true;
            }
            "--plugin" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--plugin requires a .tag file path".to_owned())?;
                cli.plugin = Some(PathBuf::from(val));
            }
            "--theme" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--theme requires system, light, or dark".to_owned())?;
                cli.theme = Some(BallisticTheme::parse(&val).ok_or_else(|| {
                    format!("Invalid --theme value `{val}` (expected system, light, or dark)")
                })?);
            }
            "--capture-ui" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--capture-ui requires an output directory".to_owned())?;
                cli.capture_ui_dir = Some(PathBuf::from(val));
            }
            "-h" | "--help" => {
                return Err(
                    "Usage: mandrake-ballistic [--game myth2|myth3] [--m3-data DIR] [--m2-data DIR] [--m2-target] [--plugin FILE.tag] [--theme system|light|dark] [--capture-ui DIR]"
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

pub fn run() -> anyhow::Result<()> {
    let cli = parse_cli(std::env::args()).map_err(|msg| anyhow::anyhow!("{msg}"))?;

    let mut wgpu_options = egui_wgpu::WgpuConfiguration::default();
    if let egui_wgpu::WgpuSetup::CreateNew(ref mut setup) = wgpu_options.wgpu_setup {
        setup.power_preference = wgpu::PowerPreference::HighPerformance;
    }

    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        wgpu_options,
        viewport: egui::ViewportBuilder::default()
            .with_title("Mandrake Ballistic — Map Editor & Preset Studio")
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([960.0, 620.0]),
        ..Default::default()
    };

    let game_override = cli.game;
    let m3_data = cli.m3_data;
    let m2_data = cli.m2_data;
    let m2_target = cli.m2_target;
    let m3_plugin = if game_override == Some(EditorGame::Myth2) {
        None
    } else {
        cli.plugin.clone()
    };
    let m2_plugin = if game_override == Some(EditorGame::Myth2) {
        cli.plugin
    } else {
        None
    };
    let theme_override = cli.theme;
    let capture_ui_dir = cli.capture_ui_dir;
    eframe::run_native(
        "Mandrake Ballistic",
        options,
        Box::new(move |cc| {
            BallisticApp::configure_style(&cc.egui_ctx);
            let mut app = BallisticApp::new_with_options(
                m3_data,
                m3_plugin,
                cc.wgpu_render_state.clone(),
                theme_override,
                capture_ui_dir,
            );
            if let Some(m2_dir) = m2_data {
                app.set_myth2_dir(m2_dir);
            }
            if m2_target {
                app.set_m2_target_mode(true);
            }
            if let Some(game) = game_override {
                app.set_editor_game(game);
            }
            if let Some(path) = m2_plugin
                && let Ok(proj) = crate::m2_studio::catalog::M2PluginProject::open_file(&path)
            {
                app.m2_studio_mut().plugin_project = proj;
                app.m2_studio_mut().plugin_revision =
                    app.m2_studio().plugin_revision.wrapping_add(1);
                if let Some(map_id) = app.m2_studio().selected_map {
                    app.open_m2_map(map_id);
                }
            }
            app.apply_active_theme(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("Ballistic UI error: {e}"))
}
