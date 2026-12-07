mod m3;
mod modals;
mod myth2;
mod tfl;
mod widgets;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use egui::{CornerRadius, Margin, RichText, Stroke, Vec2};
use mandrake_conf::plugins::PluginProfilesConfig;
use mandrake_tag::plugin_catalog::{
    M3PluginCatalog, Myth2PluginInfo, Myth2PluginKind, TflPluginCatalog, scan_m3_plugins,
    scan_myth2_plugins, scan_tfl_plugins,
};
use mandrake_tag::tfl::Game;

use self::widgets::{contains_ci, find_ci_index, suggest_profile_clone_name};
use crate::folders::{GlobalGameFolders, game_label, game_short_label};
pub use crate::format_bytes;
use crate::mod_install::{GameInstallDirs, InstallOutcome, InstallPreviewModal};
use crate::os_integration::{open_in_os, pick_open_files};
use crate::theme::LauncherPalette;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Myth2CategoryFilter {
    #[default]
    All,
    Maps,
    Tagsets,
    Enhancements,
    Interface,
    Addons,
    Metaserver,
    Patches,
}

impl Myth2CategoryFilter {
    pub(super) const ALL: [Self; 8] = [
        Self::All,
        Self::Maps,
        Self::Tagsets,
        Self::Enhancements,
        Self::Interface,
        Self::Addons,
        Self::Metaserver,
        Self::Patches,
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Maps => "Maps",
            Self::Tagsets => "Tagsets",
            Self::Enhancements => "Enhancements",
            Self::Interface => "Interface",
            Self::Addons => "Add-ons",
            Self::Metaserver => "Metaserver",
            Self::Patches => "Patches",
        }
    }

    pub(super) fn matches(self, kind: Myth2PluginKind) -> bool {
        match self {
            Self::All => true,
            Self::Maps => matches!(
                kind,
                Myth2PluginKind::MapsetOrCampaign | Myth2PluginKind::TflUnityPatch
            ),
            Self::Tagsets => matches!(kind, Myth2PluginKind::Tagset),
            Self::Enhancements => kind.is_enhancement(),
            Self::Interface => matches!(kind, Myth2PluginKind::Interface),
            Self::Addons => matches!(
                kind,
                Myth2PluginKind::AddonFormations
                    | Myth2PluginKind::AddonCamera
                    | Myth2PluginKind::AddonOther
            ),
            Self::Metaserver => matches!(kind, Myth2PluginKind::Metaserver),
            Self::Patches => kind.is_required_patch(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TflCategoryFilter {
    #[default]
    All,
    Enhancements,
    GorArchives,
}

impl TflCategoryFilter {
    pub(super) const ALL: [Self; 3] = [Self::All, Self::Enhancements, Self::GorArchives];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Enhancements => "Enhancements",
            Self::GorArchives => ".gor Archives",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum M3CategoryFilter {
    #[default]
    All,
    Enabled,
    Disabled,
}

impl M3CategoryFilter {
    pub(super) const ALL: [Self; 3] = [Self::All, Self::Enabled, Self::Disabled];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Enabled => "Enabled",
            Self::Disabled => "Disabled",
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum ProfileModal {
    New {
        game: Game,
        name_input: String,
    },
    Clone {
        game: Game,
        source_name: String,
        name_input: String,
    },
    Rename {
        game: Game,
        old_name: String,
        name_input: String,
    },
    ConfirmDelete {
        game: Game,
        name: String,
    },
}

pub(super) enum InstallModalState {
    Inspecting { rx: Receiver<InstallPreviewModal> },
    Preview(InstallPreviewModal),
    Installing { rx: Receiver<InstallOutcome> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SelectedItem {
    Myth2(PathBuf),
    TflEnhancement(PathBuf),
    TflGor(PathBuf),
    M3Plugin(PathBuf),
    M3Patch(PathBuf),
}

pub struct PluginsTabNotice {
    pub status: Option<String>,
    pub error: Option<String>,
    pub catalog_changed: bool,
}

impl PluginsTabNotice {
    pub(super) fn none() -> Self {
        Self {
            status: None,
            error: None,
            catalog_changed: false,
        }
    }
}

struct Myth2Cache {
    game_dir: PathBuf,
    config_dir: PathBuf,
    plugins: Arc<[Myth2PluginInfo]>,
}

struct TflCache {
    tfl_dir: PathBuf,
    myth2_dir: Option<PathBuf>,
    catalog: Arc<TflPluginCatalog>,
}

struct M3Cache {
    m3_dir: PathBuf,
    catalog: Arc<M3PluginCatalog>,
}

struct PendingMyth2Scan {
    generation: u64,
    game_dir: PathBuf,
    config_dir: PathBuf,
    rx: Receiver<Vec<Myth2PluginInfo>>,
}

struct PendingTflScan {
    generation: u64,
    tfl_dir: PathBuf,
    myth2_dir: Option<PathBuf>,
    rx: Receiver<TflPluginCatalog>,
}

struct PendingM3Scan {
    generation: u64,
    m3_dir: PathBuf,
    rx: Receiver<M3PluginCatalog>,
}

pub struct PluginsTabState {
    pub profiles: PluginProfilesConfig,
    scan_gen: u64,
    myth2_cache: Option<Myth2Cache>,
    tfl_cache: Option<TflCache>,
    m3_cache: Option<M3Cache>,
    myth2_scan: Option<PendingMyth2Scan>,
    tfl_scan: Option<PendingTflScan>,
    m3_scan: Option<PendingM3Scan>,

    pub(super) search: String,
    pub(super) myth2_filter: Myth2CategoryFilter,
    pub(super) tfl_filter: TflCategoryFilter,
    pub(super) m3_filter: M3CategoryFilter,
    pub(super) selected: Option<SelectedItem>,

    pub(super) profile_modal: Option<ProfileModal>,
    pub(super) install_modal: Option<InstallModalState>,
    mod_picker_rx: Option<Receiver<Vec<PathBuf>>>,
}

impl PluginsTabState {
    pub fn load(config_dir: &Path) -> (Self, Option<String>) {
        let (profiles, load_err) = match PluginProfilesConfig::load_from_config_dir(config_dir) {
            Ok(cfg) => (cfg, None),
            Err(err) => (
                PluginProfilesConfig::default(),
                Some(format!(
                    "Failed to load plugins.toml (using defaults): {err}"
                )),
            ),
        };
        (
            Self {
                profiles,
                scan_gen: 0,
                myth2_cache: None,
                tfl_cache: None,
                m3_cache: None,
                myth2_scan: None,
                tfl_scan: None,
                m3_scan: None,
                search: String::new(),
                myth2_filter: Myth2CategoryFilter::All,
                tfl_filter: TflCategoryFilter::All,
                m3_filter: M3CategoryFilter::All,
                selected: None,
                profile_modal: None,
                install_modal: None,
                mod_picker_rx: None,
            },
            load_err,
        )
    }

    pub fn invalidate_caches(&mut self) {
        self.scan_gen = self.scan_gen.wrapping_add(1);
        self.myth2_cache = None;
        self.tfl_cache = None;
        self.m3_cache = None;
        self.myth2_scan = None;
        self.tfl_scan = None;
        self.m3_scan = None;
    }

    pub fn on_game_changed(&mut self) {
        self.selected = None;
        self.search.clear();
    }

    pub fn active_cli_args(&self, game: Game) -> Vec<String> {
        self.profiles.active_cli_args(game)
    }

    pub fn poll_background(
        &mut self,
        ctx: &egui::Context,
        active_game: Game,
        folders: &GlobalGameFolders,
    ) -> PluginsTabNotice {
        let mut notice = PluginsTabNotice::none();

        if let Some(rx) = &self.mod_picker_rx {
            match rx.try_recv() {
                Ok(paths) => {
                    self.mod_picker_rx = None;
                    if !paths.is_empty() {
                        self.open_install_preview_async(&paths, active_game, folders, Some(ctx));
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.mod_picker_rx = None;
                }
            }
        }

        if let Some(scan) = &self.myth2_scan {
            match scan.rx.try_recv() {
                Ok(scanned) => {
                    let scan = self.myth2_scan.take().expect("myth2_scan present");
                    if scan.generation == self.scan_gen {
                        self.myth2_cache = Some(Myth2Cache {
                            game_dir: scan.game_dir,
                            config_dir: scan.config_dir,
                            plugins: Arc::from(scanned),
                        });
                    }
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint();
                }
                Err(TryRecvError::Disconnected) => {
                    self.myth2_scan = None;
                }
            }
        }

        if let Some(scan) = &self.tfl_scan {
            match scan.rx.try_recv() {
                Ok(scanned) => {
                    let scan = self.tfl_scan.take().expect("tfl_scan present");
                    if scan.generation == self.scan_gen {
                        self.tfl_cache = Some(TflCache {
                            tfl_dir: scan.tfl_dir,
                            myth2_dir: scan.myth2_dir,
                            catalog: Arc::new(scanned),
                        });
                    }
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint();
                }
                Err(TryRecvError::Disconnected) => {
                    self.tfl_scan = None;
                }
            }
        }

        if let Some(scan) = &self.m3_scan {
            match scan.rx.try_recv() {
                Ok(scanned) => {
                    let scan = self.m3_scan.take().expect("m3_scan present");
                    if scan.generation == self.scan_gen {
                        self.m3_cache = Some(M3Cache {
                            m3_dir: scan.m3_dir,
                            catalog: Arc::new(scanned),
                        });
                    }
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint();
                }
                Err(TryRecvError::Disconnected) => {
                    self.m3_scan = None;
                }
            }
        }

        match self.install_modal.as_ref() {
            Some(InstallModalState::Inspecting { rx }) => match rx.try_recv() {
                Ok(modal) => {
                    self.install_modal = Some(InstallModalState::Preview(modal));
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint();
                }
                Err(TryRecvError::Disconnected) => {
                    self.install_modal = None;
                }
            },
            Some(InstallModalState::Installing { rx }) => match rx.try_recv() {
                Ok(outcome) => {
                    self.install_modal = None;
                    self.invalidate_caches();
                    notice.catalog_changed = true;
                    if !outcome.errors.is_empty() {
                        notice.error = Some(outcome.errors.join("; "));
                    }
                    if !outcome.installed.is_empty() {
                        let n = outcome.installed.len();
                        notice.status = Some(if n == 1 {
                            format!(
                                "Installed `{}`.",
                                outcome.installed[0]
                                    .1
                                    .file_name()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_default()
                            )
                        } else {
                            format!("Installed {n} plugin files.")
                        });
                    }
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint();
                }
                Err(TryRecvError::Disconnected) => {
                    self.install_modal = None;
                }
            },
            Some(InstallModalState::Preview(_)) | None => {}
        }

        notice
    }

    pub fn handle_dropped_files(
        &mut self,
        ctx: &egui::Context,
        active_game: Game,
        folders: &GlobalGameFolders,
    ) -> bool {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if dropped.is_empty() {
            return false;
        }
        self.open_install_preview_async(&dropped, active_game, folders, Some(ctx));
        true
    }

    pub fn open_install_preview(
        &mut self,
        paths: &[PathBuf],
        active_game: Game,
        folders: &GlobalGameFolders,
    ) {
        self.open_install_preview_async(paths, active_game, folders, None);
    }

    fn open_install_preview_async(
        &mut self,
        paths: &[PathBuf],
        active_game: Game,
        folders: &GlobalGameFolders,
        ctx: Option<&egui::Context>,
    ) {
        let paths = paths.to_vec();
        let myth2_dir = folders.effective_dir(Game::Myth2).map(Path::to_path_buf);
        let tfl_dir = folders.effective_dir(Game::Tfl).map(Path::to_path_buf);
        let myth3_dir = folders.effective_dir(Game::Myth3).map(Path::to_path_buf);
        let repaint_ctx = ctx.cloned();
        let (tx, rx) = mpsc::channel();
        self.install_modal = Some(InstallModalState::Inspecting { rx });
        std::thread::spawn(move || {
            let dirs = GameInstallDirs {
                myth2: myth2_dir.as_deref(),
                tfl: tfl_dir.as_deref(),
                myth3: myth3_dir.as_deref(),
            };
            let modal = InstallPreviewModal::inspect_sources(&paths, active_game, dirs);
            let _ = tx.send(modal);
            if let Some(c) = repaint_ctx {
                c.request_repaint();
            }
        });
    }

    pub(super) fn save_profiles(&self, config_dir: &Path, notice: &mut PluginsTabNotice) {
        if let Err(err) = self.profiles.save_to_config_dir(config_dir) {
            notice.error = Some(format!("Failed to save plugins.toml: {err}"));
        }
    }

    pub(super) fn ensure_myth2_catalog(
        &mut self,
        game_dir: Option<&Path>,
        config_dir: &Path,
        ctx: &egui::Context,
    ) -> (Option<Arc<[Myth2PluginInfo]>>, bool) {
        let Some(dir) = game_dir else {
            return (None, false);
        };
        if let Some(cache) = &self.myth2_cache
            && cache.game_dir == dir
            && cache.config_dir == config_dir
        {
            return (Some(Arc::clone(&cache.plugins)), false);
        }
        let already_scanning = self
            .myth2_scan
            .as_ref()
            .is_some_and(|s| s.game_dir == dir && s.config_dir == config_dir);
        if !already_scanning {
            let generation = self.scan_gen;
            let game_dir_owned = dir.to_path_buf();
            let config_dir_owned = config_dir.to_path_buf();
            let scan_dir = game_dir_owned.clone();
            let scan_cfg = config_dir_owned.clone();
            let repaint_ctx = ctx.clone();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let dl_dir = scan_cfg.join("downloads");
                let downloads = dl_dir.is_dir().then_some(dl_dir);
                let scanned = scan_myth2_plugins(&scan_dir, downloads.as_deref());
                let _ = tx.send(scanned);
                repaint_ctx.request_repaint();
            });
            self.myth2_scan = Some(PendingMyth2Scan {
                generation,
                game_dir: game_dir_owned,
                config_dir: config_dir_owned,
                rx,
            });
        }
        (None, true)
    }

    pub(super) fn ensure_tfl_catalog(
        &mut self,
        tfl_dir: Option<&Path>,
        myth2_dir: Option<&Path>,
        ctx: &egui::Context,
    ) -> (Option<Arc<TflPluginCatalog>>, bool) {
        let Some(dir) = tfl_dir else {
            return (None, false);
        };
        let m2_owned = myth2_dir.map(Path::to_path_buf);
        if let Some(cache) = &self.tfl_cache
            && cache.tfl_dir == dir
            && cache.myth2_dir == m2_owned
        {
            return (Some(Arc::clone(&cache.catalog)), false);
        }
        let already_scanning = self
            .tfl_scan
            .as_ref()
            .is_some_and(|s| s.tfl_dir == dir && s.myth2_dir == m2_owned);
        if !already_scanning {
            let generation = self.scan_gen;
            let tfl_owned = dir.to_path_buf();
            let scan_tfl = tfl_owned.clone();
            let scan_m2 = m2_owned.clone();
            let repaint_ctx = ctx.clone();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let scanned = scan_tfl_plugins(&scan_tfl, scan_m2.as_deref());
                let _ = tx.send(scanned);
                repaint_ctx.request_repaint();
            });
            self.tfl_scan = Some(PendingTflScan {
                generation,
                tfl_dir: tfl_owned,
                myth2_dir: m2_owned,
                rx,
            });
        }
        (None, true)
    }

    pub(super) fn ensure_m3_catalog(
        &mut self,
        m3_dir: Option<&Path>,
        ctx: &egui::Context,
    ) -> (Option<Arc<M3PluginCatalog>>, bool) {
        let Some(dir) = m3_dir else {
            return (None, false);
        };
        if let Some(cache) = &self.m3_cache
            && cache.m3_dir == dir
        {
            return (Some(Arc::clone(&cache.catalog)), false);
        }
        let already_scanning = self.m3_scan.as_ref().is_some_and(|s| s.m3_dir == dir);
        if !already_scanning {
            let generation = self.scan_gen;
            let m3_owned = dir.to_path_buf();
            let scan_m3 = m3_owned.clone();
            let repaint_ctx = ctx.clone();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let scanned = scan_m3_plugins(&scan_m3);
                let _ = tx.send(scanned);
                repaint_ctx.request_repaint();
            });
            self.m3_scan = Some(PendingM3Scan {
                generation,
                m3_dir: m3_owned,
                rx,
            });
        }
        (None, true)
    }

    pub fn render_tab(
        &mut self,
        ui: &mut egui::Ui,
        game: Game,
        config_dir: &Path,
        folders: &GlobalGameFolders,
    ) -> PluginsTabNotice {
        let mut notice = PluginsTabNotice::none();
        let palette = LauncherPalette::for_ui(ui);

        let hovering_files = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
        if hovering_files {
            egui::Frame::group(ui.style())
                .fill(palette.info_banner_bg)
                .stroke(Stroke::new(1.5, palette.info_banner_border))
                .inner_margin(Margin::same(10))
                .corner_radius(CornerRadius::same(6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(
                            "Drop Myth II plugins, Myth III .tag files, TFL .gor archives, or .zip packs here to install.",
                        )
                        .strong()
                        .color(palette.info_banner_text),
                    );
                });
            ui.add_space(6.0);
        }

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{} — Plugins", game_label(game)))
                    .size(16.0)
                    .strong()
                    .color(palette.title_text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new("Switch Game in the top bar to manage another game's plugins.")
                        .small()
                        .color(palette.muted_text),
                );
            });
        });
        ui.add_space(6.0);

        self.render_profile_bar(ui, game, config_dir, &mut notice);
        ui.add_space(8.0);

        match game {
            Game::Myth2 => self.render_myth2_view(ui, config_dir, folders, &mut notice),
            Game::Tfl => self.render_tfl_view(ui, config_dir, folders, &mut notice),
            Game::Myth3 => self.render_m3_view(ui, config_dir, folders, &mut notice),
        }

        notice
    }

    pub fn render_modals(&mut self, ctx: &egui::Context, config_dir: &Path) -> PluginsTabNotice {
        let mut notice = PluginsTabNotice::none();
        self.render_profile_modal(ctx, config_dir, &mut notice);
        self.render_install_modal(ctx);
        notice
    }

    fn render_profile_bar(
        &mut self,
        ui: &mut egui::Ui,
        game: Game,
        config_dir: &Path,
        notice: &mut PluginsTabNotice,
    ) {
        let palette = LauncherPalette::for_ui(ui);
        egui::Frame::group(ui.style())
            .fill(palette.card_bg)
            .stroke(Stroke::new(1.0, palette.card_border))
            .inner_margin(Margin::symmetric(12, 8))
            .corner_radius(CornerRadius::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Mod Profile:")
                            .strong()
                            .color(palette.heading_text),
                    );

                    let active_name = self.profiles.active_profile_name(game).to_owned();
                    let names: Vec<String> = self
                        .profiles
                        .profile_names(game)
                        .into_iter()
                        .map(str::to_owned)
                        .collect();

                    let mut selected_profile: Option<String> = None;
                    egui::ComboBox::from_id_salt(("plugin_profile_combo", game as u8))
                        .width(190.0)
                        .selected_text(&active_name)
                        .show_ui(ui, |ui| {
                            for name in &names {
                                if ui.selectable_label(*name == active_name, name).clicked() {
                                    selected_profile = Some(name.clone());
                                }
                            }
                        });
                    if let Some(next) = selected_profile
                        && next != active_name
                    {
                        if let Err(err) = self.profiles.set_active_profile(game, &next) {
                            notice.error = Some(err);
                        } else {
                            self.save_profiles(config_dir, notice);
                            notice.status = Some(format!(
                                "Switched {} mod profile to `{next}`",
                                game_short_label(game)
                            ));
                        }
                    }

                    if ui.button("New...").clicked() {
                        self.profile_modal = Some(ProfileModal::New {
                            game,
                            name_input: String::new(),
                        });
                    }
                    if ui.button("Clone...").clicked() {
                        self.profile_modal = Some(ProfileModal::Clone {
                            game,
                            source_name: active_name.clone(),
                            name_input: suggest_profile_clone_name(&active_name, &names),
                        });
                    }
                    if ui.button("Rename...").clicked() {
                        self.profile_modal = Some(ProfileModal::Rename {
                            game,
                            old_name: active_name.clone(),
                            name_input: active_name.clone(),
                        });
                    }

                    let can_delete = names.len() > 1;
                    let del_resp = ui
                        .add_enabled(can_delete, egui::Button::new("Delete"))
                        .on_disabled_hover_text("Cannot delete the last profile");
                    if del_resp.clicked() {
                        self.profile_modal = Some(ProfileModal::ConfirmDelete {
                            game,
                            name: active_name,
                        });
                    }

                    let arg_count = self.profiles.active_cli_args(game).len() / 2;
                    let summary = if arg_count == 0 {
                        "Default (no overrides)".to_owned()
                    } else if arg_count == 1 {
                        "1 active CLI override".to_owned()
                    } else {
                        format!("{arg_count} active CLI overrides")
                    };
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(summary).small().color(palette.muted_text));
                    });
                });
            });
    }

    pub(super) fn render_action_bar(
        &mut self,
        ui: &mut egui::Ui,
        game: Game,
        game_dir: Option<&Path>,
        notice: &mut PluginsTabNotice,
    ) {
        let palette = LauncherPalette::for_ui(ui);
        ui.horizontal_wrapped(|ui| {
            let install_btn = egui::Button::new(
                RichText::new("Install Mod / ZIP...")
                    .strong()
                    .color(palette.selected_badge_text),
            )
            .fill(palette.selected_badge_bg);
            let install_busy = self.mod_picker_rx.is_some() || self.install_modal.is_some();
            if ui
                .add_enabled(!install_busy, install_btn)
                .on_hover_text(
                    "Pick a .zip archive, Myth II plugin, TFL .gor, or Myth III .tag file to inspect and install",
                )
                .clicked()
            {
                let start = game_dir.map(Path::to_path_buf);
                let ctx = ui.ctx().clone();
                let (tx, rx) = mpsc::channel();
                self.mod_picker_rx = Some(rx);
                std::thread::spawn(move || {
                    let picked = pick_open_files(
                        "Select Mods or ZIP Archives to Install",
                        start.as_deref(),
                        "Myth Mods & Archives",
                        &["zip", "tag", "gor"],
                    );
                    let _ = tx.send(picked);
                    ctx.request_repaint();
                });
            }

            if ui
                .add_enabled(
                    game_dir.is_some(),
                    egui::Button::new("Open plugins/ Folder"),
                )
                .clicked()
                && let Some(dir) = game_dir
            {
                let plugins_dir = dir.join("plugins");
                if let Err(err) = std::fs::create_dir_all(&plugins_dir) {
                    notice.error = Some(format!("Cannot open plugins folder: {err}"));
                } else if let Err(err) = open_in_os(&plugins_dir) {
                    notice.error = Some(err);
                }
            }

            if game == Game::Tfl
                && ui
                    .add_enabled(game_dir.is_some(), egui::Button::new("Open tags/ Folder"))
                    .clicked()
                && let Some(dir) = game_dir
            {
                let tags_dir = dir.join("tags");
                if let Err(err) = open_in_os(&tags_dir) {
                    notice.error = Some(err);
                }
            }

            if ui.button("Refresh").clicked() {
                self.invalidate_caches();
                notice.catalog_changed = true;
                notice.status = Some(format!(
                    "Rescanning {} plugins...",
                    game_short_label(game)
                ));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!self.search.is_empty(), egui::Button::new("Clear"))
                    .clicked()
                {
                    self.search.clear();
                }
                ui.add_sized(
                    Vec2::new(190.0, 24.0),
                    egui::TextEdit::singleline(&mut self.search).hint_text("Search plugins..."),
                );
            });
        });
    }
}

pub fn set_disabled_flag(disabled_list: &mut Vec<String>, name: &str, disabled: bool) {
    disabled_list.retain(|item| !item.eq_ignore_ascii_case(name));
    if disabled {
        disabled_list.push(name.to_owned());
    }
}

pub fn set_ordered_list_member(list: &mut Vec<String>, name: &str, enabled: bool) {
    let exists = contains_ci(list, name);
    if enabled && !exists {
        list.push(name.to_owned());
    } else if !enabled && exists {
        list.retain(|item| !item.eq_ignore_ascii_case(name));
    }
}

pub fn move_ordered_list_item(list: &mut [String], name: &str, delta: i32) -> bool {
    let Some(idx) = find_ci_index(list, name) else {
        return false;
    };
    let target = if delta < 0 {
        idx.checked_sub(1)
    } else if delta > 0 && idx + 1 < list.len() {
        Some(idx + 1)
    } else {
        None
    };
    let Some(next) = target else {
        return false;
    };
    list.swap(idx, next);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordered_list_toggle_and_reorder_helpers() {
        let mut packs = Vec::new();
        set_ordered_list_member(&mut packs, "Detail Pack", true);
        set_ordered_list_member(&mut packs, "HD Sprites", true);
        set_ordered_list_member(&mut packs, "detail pack", true);
        assert_eq!(packs, vec!["Detail Pack", "HD Sprites"]);

        assert!(move_ordered_list_item(&mut packs, "HD Sprites", -1));
        assert_eq!(packs, vec!["HD Sprites", "Detail Pack"]);
        assert!(!move_ordered_list_item(&mut packs, "HD Sprites", -1));

        assert!(move_ordered_list_item(&mut packs, "HD Sprites", 1));
        assert_eq!(packs, vec!["Detail Pack", "HD Sprites"]);
        assert!(!move_ordered_list_item(&mut packs, "HD Sprites", 1));

        set_ordered_list_member(&mut packs, "detail pack", false);
        assert_eq!(packs, vec!["HD Sprites"]);
    }

    #[test]
    fn disabled_flag_helper_is_case_insensitive_and_deduplicated() {
        let mut disabled = Vec::new();
        set_disabled_flag(&mut disabled, "Chimera", true);
        set_disabled_flag(&mut disabled, "chimera", true);
        assert_eq!(disabled, vec!["chimera"]);

        set_disabled_flag(&mut disabled, "CHIMERA", false);
        assert!(disabled.is_empty());
    }

    #[test]
    fn async_catalog_scan_populates_arc_cache_without_recloning() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{Duration, Instant};

        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mandrake-plugins-tab-async-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg_dir = dir.join("cfg");
        let m2_dir = dir.join("myth2");
        std::fs::create_dir_all(m2_dir.join("plugins")).unwrap();
        std::fs::create_dir_all(&cfg_dir).unwrap();

        let (mut tab, err) = PluginsTabState::load(&cfg_dir);
        assert!(err.is_none());

        let ctx = egui::Context::default();
        let folders = GlobalGameFolders::default();
        let (initial, scanning) = tab.ensure_myth2_catalog(Some(&m2_dir), &cfg_dir, &ctx);
        assert!(initial.is_none());
        assert!(scanning);

        let deadline = Instant::now() + Duration::from_secs(5);
        while tab.myth2_cache.is_none() && Instant::now() < deadline {
            tab.poll_background(&ctx, Game::Myth2, &folders);
            std::thread::sleep(Duration::from_millis(5));
        }

        let (first, scanning1) = tab.ensure_myth2_catalog(Some(&m2_dir), &cfg_dir, &ctx);
        let (second, scanning2) = tab.ensure_myth2_catalog(Some(&m2_dir), &cfg_dir, &ctx);
        assert!(!scanning1 && !scanning2);
        let first = first.expect("cached arc");
        let second = second.expect("cached arc");
        assert!(Arc::ptr_eq(&first, &second));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
