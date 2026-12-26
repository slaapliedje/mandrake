mod advanced_tabs;
mod bagrada_tab;
mod chrome;
mod controls_tab;
mod modals;
mod report_modal;
mod server_tab;
mod state;
mod tabs;
#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use egui::{CornerRadius, Margin, RichText, Stroke, Vec2};
use mandrake_common::report::{PendingCrashReport, RedactionContext};
use mandrake_conf::{
    AoPref, CutsceneFilterPref, EnhancedWaterPref, FirePref, FogPref, FpsCapPref, HdrPref,
    MenuArtPref, NIGHT_BRIGHTNESS_DEFAULT, NIGHT_BRIGHTNESS_MAX, NIGHT_BRIGHTNESS_MIN,
    NIGHT_BRIGHTNESS_STEP, PreferencesState, RESOLUTION_SCALE_MAX, RESOLUTION_SCALE_MIN,
    ReverbPref, STREAM_BUDGET_TENTHS_DEFAULT, STREAM_BUDGET_TENTHS_MAX, STREAM_BUDGET_TENTHS_MIN,
    SamplingPref, SpriteFilterPref, TflSelectionPref, TflSoundRulesPref, TflStatusBarPref,
    UiFilterPref, UiScalePref, clamp_night_brightness, format_night_brightness_label,
    step_night_brightness,
};
use mandrake_session::metaserver::DEFAULT_METASERVER_HOST;
use mandrake_tag::tfl::Game;

use crate::controls::{
    ActionGroup, CapsLockOption, ControlAction, ControlsProfile, ControlsSet,
    HorizMouseMovementOption, KeyBinding, KeyModifiers, LayoutPreset, MouseWheelOption,
    Myth2InputPrefs, Myth2InputSet, MythKey, RightClickOption, binding_from_egui_key,
    egui_key_to_myth_key, find_myth2_input_prefs_path, find_myth2_preferences_dir,
    format_binding_list, is_egui_modifier_key, load_myth2_input_prefs_file,
};
use crate::folders::{FolderValidation, GlobalGameFolders, game_label, game_short_label};
use crate::invite_join::{parse_launcher_invite_input, resolve_invite_target};
use crate::launch::{
    BallisticLaunchSpec, LaunchOutcome, LaunchSpec, build_ballistic_command,
    build_join_server_session_args, build_launch_command, build_replay_session_args,
    default_recordings_start_dir, resolve_ballistic_binary, resolve_mandrake_binary,
    resolve_server_binary, run_mandrake_from_launcher, spawn_detached_command, split_extra_args,
};
use crate::launcher_state::{
    LAUNCHER_SCALE_DEFAULT_PCT, LAUNCHER_SCALE_MAX_PCT, LAUNCHER_SCALE_MIN_PCT,
    LAUNCHER_SCALE_PRESETS_PCT, LAUNCHER_SCALE_STEP_PCT, LauncherState, clamp_launcher_scale_pct,
    step_launcher_scale_pct,
};
use crate::m3_in_m2::{
    M3InM2AssetStatus, M3InM2StatusSeverity, import_m3_mp_assets_to_dir, read_experimental_m3_maps,
    write_experimental_m3_maps,
};
use crate::os_integration::{open_in_os, open_url, pick_folder, pick_open_files};
use crate::per_map::{
    AppendBlockResult, MapCatalogCache, MapEntry, PerMapBlockKind, PerMapError, PerMapGame,
    append_map_block, shipped_per_map_defaults, validate_per_map_toml,
};
use crate::plugins_tab::PluginsTabState;
use crate::png_out::write_rgba_png;
use crate::presets::{PresetId, PresetStore, ShippedPreset, validate_custom_name};
use crate::server_host::{ManagedServerProcess, ServerHostConfig};
use crate::tfl_sprite_cache::{
    TflCacheJobKind, TflCacheNotice, TflCacheState, TflSpriteCacheManager, format_status_summary,
};
use crate::theme::{LauncherPalette, LauncherTheme, dark_visuals, light_visuals};
use crate::toml_patch::{
    MetaserverHostOverrides, NET_PROFILE_NAME, read_metaserver_host_overrides_from_dir,
    validate_metaserver_host_override, write_metaserver_host_overrides_file,
};
use crate::updater::{
    CURRENT_VERSION, GITHUB_RELEASES_PAGE_URL, InstallLocation, InstallOutcome, ReleaseInfo,
    ReleaseTarget, check_can_self_update_current, download_verify_and_install,
    fetch_latest_release, is_newer_version, relaunch_launcher_with_overrides,
};

const ALL_GAMES: [Game; 3] = [Game::Myth2, Game::Tfl, Game::Myth3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherTab {
    GamesAndFolders,
    Plugins,
    Display,
    Audio,
    Interface,
    Controls,
    PerMapOptions,
    Bagrada,
    Server,
    Advanced,
}

impl LauncherTab {
    pub const ALL: [Self; 10] = [
        Self::GamesAndFolders,
        Self::Plugins,
        Self::Display,
        Self::Audio,
        Self::Interface,
        Self::Controls,
        Self::PerMapOptions,
        Self::Bagrada,
        Self::Server,
        Self::Advanced,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::GamesAndFolders => "Games & Folders",
            Self::Plugins => "Plugins",
            Self::Display => "Display",
            Self::Audio => "Audio",
            Self::Interface => "Interface",
            Self::Controls => "Controls",
            Self::PerMapOptions => "Per-Map Options",
            Self::Bagrada => "Bagrada",
            Self::Server => "Server",
            Self::Advanced => "Advanced",
        }
    }

    pub const fn capture_filename(self) -> &'static str {
        match self {
            Self::GamesAndFolders => "01_games.png",
            Self::Plugins => "02_plugins.png",
            Self::Display => "03_display.png",
            Self::Audio => "04_audio.png",
            Self::Interface => "05_interface.png",
            Self::Controls => "06_controls.png",
            Self::PerMapOptions => "07_per_map.png",
            Self::Bagrada => "08_bagrada.png",
            Self::Server => "09_server.png",
            Self::Advanced => "10_advanced.png",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct KeyCaptureState {
    profile: ControlsProfile,
    action: ControlAction,
    pending_modifier: Option<MythKey>,
}

#[derive(Clone, Debug)]
enum ModalDialog {
    ClonePreset {
        name_input: String,
        save_pending_edits: bool,
        play_after_save: bool,
    },
    RenamePreset {
        old_name: String,
        new_name: String,
    },
    ConfirmDelete {
        name: String,
    },
    ShippedPerMapDefaults,
    ImportMyth2Controls {
        target_profile: ControlsProfile,
        source_path: Option<PathBuf>,
        parsed: Result<Myth2InputPrefs, String>,
        selected_set: usize,
    },
    JoinInvite {
        input: String,
        direct_game: Game,
        error: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UpdateCheckOutcome {
    pub(super) release: ReleaseInfo,
    pub(super) is_newer: bool,
    pub(super) install_check: Option<Result<InstallLocation, String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum UpdatePhase {
    Checking,
    UpToDate {
        release: ReleaseInfo,
        install_check: Result<InstallLocation, String>,
    },
    Available {
        release: ReleaseInfo,
        install_check: Result<InstallLocation, String>,
    },
    Downloading {
        release: ReleaseInfo,
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying {
        release: ReleaseInfo,
    },
    Installing {
        release: ReleaseInfo,
    },
    Installed {
        release: ReleaseInfo,
        outcome: InstallOutcome,
    },
    Error {
        message: String,
        release: Option<ReleaseInfo>,
    },
}

impl UpdatePhase {
    pub(super) fn release(&self) -> Option<&ReleaseInfo> {
        match self {
            Self::Checking => None,
            Self::UpToDate { release, .. }
            | Self::Available { release, .. }
            | Self::Downloading { release, .. }
            | Self::Verifying { release }
            | Self::Installing { release }
            | Self::Installed { release, .. } => Some(release),
            Self::Error { release, .. } => release.as_ref(),
        }
    }

    pub(super) fn is_in_flight_install(&self) -> bool {
        matches!(
            self,
            Self::Downloading { .. } | Self::Verifying { .. } | Self::Installing { .. }
        )
    }
}

#[derive(Clone, Debug)]
pub(super) enum UpdateWorkerEvent {
    CheckCompleted(Result<Box<UpdateCheckOutcome>, String>),
    DownloadProgress { downloaded: u64, total: Option<u64> },
    Verifying,
    Installing,
    InstallCompleted(Result<InstallOutcome, String>),
}

pub(super) struct UpdateModalState {
    pub(super) phase: UpdatePhase,
    pub(super) target: ReleaseTarget,
    pub(super) open: bool,
}

type CaptureSlot = Arc<Mutex<Option<Result<(), String>>>>;

#[derive(Clone, Debug)]
struct CaptureScript {
    out_dir: PathBuf,
    tab_index: usize,
    modal_stage: u8,
    settle_frames: u8,
    pending_save: Option<CaptureSlot>,
}

impl CaptureScript {
    fn new(out_dir: PathBuf) -> Self {
        Self {
            out_dir,
            tab_index: 0,
            modal_stage: 0,
            settle_frames: 3,
            pending_save: None,
        }
    }
}

#[derive(Clone, Debug)]
struct ActiveLaunchContext {
    started_at: SystemTime,
    game: Game,
    preset_label: String,
    conf_path: PathBuf,
    cli_args: Vec<String>,
}

pub struct LauncherApp {
    config_dir: PathBuf,
    mandrake_bin: PathBuf,
    ballistic_bin: Option<PathBuf>,
    server_bin: Option<PathBuf>,
    folders: GlobalGameFolders,
    folder_inputs: [String; 3],
    store: PresetStore,
    state: LauncherState,
    active_theme: LauncherTheme,
    active_scale_pct: u16,
    theme_changed_in_session: bool,
    scale_changed_in_session: bool,

    active_tab: LauncherTab,
    prefs: PreferencesState,
    controls: ControlsSet,
    controls_profile: ControlsProfile,
    controls_search: String,
    key_capture: Option<KeyCaptureState>,
    shipped_modified: bool,

    per_map_text: String,
    saved_per_map_text: String,
    per_map_validation: Result<(), PerMapError>,
    map_catalog: MapCatalogCache,
    interface_plugins_cache: (Option<PathBuf>, Vec<String>),
    per_map_game: PerMapGame,
    per_map_block_kind: PerMapBlockKind,
    per_map_selected_id: Option<String>,
    per_map_search: String,
    per_map_add_notice: Option<(bool, String)>,

    plugins_tab: PluginsTabState,
    bagrada: bagrada_tab::BagradaTabState,
    server_config: ServerHostConfig,
    server_process: ManagedServerProcess,
    server_map_search: String,
    server_show_password: bool,
    server_show_meta_password: bool,
    server_log_last_rev: u64,
    server_films_picker_rx: Option<Receiver<Option<PathBuf>>>,
    tfl_sprite_cache: TflSpriteCacheManager,
    experimental_m3_maps: bool,
    m3_in_m2_status: M3InM2AssetStatus,
    metaserver_host_saved: MetaserverHostOverrides,
    metaserver_host_myth2_input: String,
    metaserver_host_tfl_input: String,
    metaserver_host_m3_input: String,
    uri_registration: crate::uri_register::UriRegistrationStatus,

    shipped_per_map_reference: String,

    modal: Option<ModalDialog>,
    report_modal: Option<report_modal::ReportModalState>,
    update_modal: Option<UpdateModalState>,
    available_update: Option<UpdateCheckOutcome>,
    status_notice: Option<String>,
    error_notice: Option<String>,
    launch_error: Option<LaunchErrorBanner>,

    active_launch: Option<ActiveLaunchContext>,
    running_rx: Option<Receiver<LaunchOutcome>>,
    picker_rx: Option<Receiver<(Game, Option<PathBuf>)>>,
    controls_import_picker_rx: Option<Receiver<Option<PathBuf>>>,
    m3_import_picker_rx: Option<Receiver<Option<PathBuf>>>,
    m3_import_rx: Option<Receiver<Result<mandrake_m3_in_m2::ImportReport, String>>>,
    film_replay_picker_rx: Option<Receiver<(Game, Option<PathBuf>)>>,
    invite_resolve_rx: Option<Receiver<Result<String, String>>>,
    banner_save_rx: Option<Receiver<Option<Result<PathBuf, String>>>>,
    update_rx: Option<Receiver<UpdateWorkerEvent>>,

    capture: Option<CaptureScript>,
}

#[derive(Clone, Debug)]
struct LaunchErrorBanner {
    summary: String,
    stderr_tail: String,
    pending_report: PendingCrashReport,
    source_pending_path: Option<PathBuf>,
}

impl LauncherApp {
    pub fn new(
        config_dir: PathBuf,
        capture_dir: Option<PathBuf>,
        theme_override: Option<LauncherTheme>,
        scale_override: Option<u16>,
    ) -> Self {
        let mandrake_bin = resolve_mandrake_binary();
        let ballistic_bin = resolve_ballistic_binary();
        let server_bin = resolve_server_binary();
        let folders = GlobalGameFolders::load(&config_dir);
        let store = PresetStore::discover(config_dir.clone());
        let mut state = LauncherState::load(&config_dir);
        let active_theme = theme_override.unwrap_or(state.theme);
        let active_scale_pct =
            clamp_launcher_scale_pct(scale_override.unwrap_or(state.ui_scale_pct));
        let startup_preset = state.startup_preset();
        state.preset = if store.exists(&startup_preset) {
            startup_preset
        } else {
            PresetId::default()
        };

        let loaded = store.load(&state.preset).unwrap_or_else(|_| {
            state.preset = PresetId::default();
            store
                .load(&state.preset)
                .expect("shipped preset template is valid TOML")
        });

        let folder_inputs = [
            folders
                .effective_dir(Game::Myth2)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            folders
                .effective_dir(Game::Tfl)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            folders
                .effective_dir(Game::Myth3)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ];

        let per_map_validation = validate_per_map_toml(&loaded.per_map_toml);
        let controls_profile = ControlsProfile::for_game(state.game);
        let per_map_game = PerMapGame::for_game(state.game);
        let (plugins_tab, plugins_load_err) = PluginsTabState::load(&config_dir);
        let (server_config, server_load_err) = ServerHostConfig::load_from_config_dir(&config_dir);
        let bagrada = bagrada_tab::BagradaTabState::new(
            &config_dir,
            &state.bagrada_api_base,
            &state.bagrada_api_title,
            state.bagrada_last_instance,
            state.bagrada_account_collapsed,
        );
        let experimental_m3_maps = read_experimental_m3_maps(&config_dir);
        let m3_in_m2_status =
            M3InM2AssetStatus::inspect(&config_dir, folders.effective_dir(Game::Myth3));
        let metaserver_host_saved = read_metaserver_host_overrides_from_dir(&config_dir);
        let metaserver_host_myth2_input = metaserver_host_saved.myth2.clone().unwrap_or_default();
        let metaserver_host_tfl_input = metaserver_host_saved
            .tfl
            .clone()
            .unwrap_or_else(|| DEFAULT_METASERVER_HOST.to_owned());
        let metaserver_host_m3_input = metaserver_host_saved
            .m3
            .clone()
            .unwrap_or_else(|| DEFAULT_METASERVER_HOST.to_owned());
        let uri_registration = crate::uri_register::inspect_mandrake_uri_scheme(&mandrake_bin);

        Self {
            config_dir,
            mandrake_bin,
            ballistic_bin,
            server_bin,
            folders,
            folder_inputs,
            store,
            state,
            active_theme,
            active_scale_pct,
            theme_changed_in_session: false,
            scale_changed_in_session: false,
            active_tab: LauncherTab::GamesAndFolders,
            prefs: loaded.preferences,
            controls: loaded.controls,
            controls_profile,
            controls_search: String::new(),
            key_capture: None,
            shipped_modified: false,
            per_map_text: loaded.per_map_toml.clone(),
            saved_per_map_text: loaded.per_map_toml,
            per_map_validation,
            map_catalog: MapCatalogCache::default(),
            interface_plugins_cache: (None, Vec::new()),
            per_map_game,
            per_map_block_kind: PerMapBlockKind::Fog,
            per_map_selected_id: None,
            per_map_search: String::new(),
            per_map_add_notice: None,
            plugins_tab,
            bagrada,
            server_config,
            server_process: ManagedServerProcess::new(),
            server_map_search: String::new(),
            server_show_password: false,
            server_show_meta_password: false,
            server_log_last_rev: 0,
            server_films_picker_rx: None,
            tfl_sprite_cache: TflSpriteCacheManager::new(),
            experimental_m3_maps,
            m3_in_m2_status,
            metaserver_host_saved,
            metaserver_host_myth2_input,
            metaserver_host_tfl_input,
            metaserver_host_m3_input,
            uri_registration,
            shipped_per_map_reference: shipped_per_map_defaults(),
            modal: None,
            report_modal: None,
            update_modal: None,
            available_update: None,
            status_notice: None,
            error_notice: plugins_load_err.or(server_load_err),
            launch_error: None,
            active_launch: None,
            running_rx: None,
            picker_rx: None,
            controls_import_picker_rx: None,
            m3_import_picker_rx: None,
            m3_import_rx: None,
            film_replay_picker_rx: None,
            invite_resolve_rx: None,
            banner_save_rx: None,
            update_rx: None,
            capture: capture_dir.map(CaptureScript::new),
        }
    }

    pub fn apply_active_theme(&self, ctx: &egui::Context) {
        ctx.set_theme(self.active_theme.to_egui_preference());
    }

    pub fn apply_active_scale(&self, ctx: &egui::Context) {
        ctx.set_zoom_factor(f32::from(self.active_scale_pct) / 100.0);
    }

    pub fn configure_style(ctx: &egui::Context) {
        // Keyboard zoom is handled explicitly so key capture is respected and changes persist.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        ctx.set_visuals_of(egui::Theme::Dark, dark_visuals());
        ctx.set_visuals_of(egui::Theme::Light, light_visuals());
        ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = Vec2::new(8.0, 6.0);
            style.spacing.button_padding = Vec2::new(10.0, 5.0);
            style.spacing.interact_size.y = 26.0;
            style.spacing.slider_width = 180.0;
        });
    }

    fn section_frame(
        ui: &mut egui::Ui,
        title: &str,
        subtitle: Option<&str>,
        body: impl FnOnce(&mut egui::Ui),
    ) {
        let palette = LauncherPalette::for_ui(ui);
        egui::Frame::group(ui.style())
            .fill(palette.card_bg)
            .stroke(Stroke::new(1.0, palette.card_border))
            .inner_margin(Margin::same(14))
            .corner_radius(CornerRadius::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(title)
                        .size(15.0)
                        .strong()
                        .color(palette.heading_text),
                );
                if let Some(sub) = subtitle {
                    ui.label(RichText::new(sub).small().color(palette.muted_text));
                }
                ui.add_space(8.0);
                body(ui);
            });
    }
}

impl eframe::App for LauncherApp {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.server_process.stop();
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_background_tasks(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_background_tasks(&ctx);
        self.handle_scale_shortcuts(&ctx);
        let palette = LauncherPalette::for_ui(ui);

        egui::Panel::top("launcher_header")
            .frame(
                egui::Frame::new()
                    .fill(palette.chrome_bg)
                    .inner_margin(Margin::symmetric(16, 10))
                    .stroke(Stroke::new(1.0, palette.chrome_border)),
            )
            .show(ui, |ui| {
                self.render_header(ui);
            });

        egui::Panel::bottom("launcher_footer")
            .frame(
                egui::Frame::new()
                    .fill(palette.chrome_bg)
                    .inner_margin(Margin::symmetric(16, 10))
                    .stroke(Stroke::new(1.0, palette.chrome_border)),
            )
            .show(ui, |ui| {
                self.render_footer(ui);
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(palette.canvas_bg)
                    .inner_margin(Margin::same(16)),
            )
            .show(ui, |ui| {
                self.render_banners(ui);
                egui::ScrollArea::vertical()
                    .id_salt(("tab_scroll", self.active_tab as u8))
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.active_tab {
                        LauncherTab::GamesAndFolders => self.render_games_tab(ui),
                        LauncherTab::Plugins => {
                            let ballistic_err = self.can_launch_ballistic(self.state.game).err();
                            let notice = self.plugins_tab.render_tab_with_ballistic(
                                ui,
                                self.state.game,
                                &self.config_dir,
                                &self.folders,
                                ballistic_err.as_deref(),
                            );
                            self.apply_plugins_notice(notice);
                        }
                        LauncherTab::Display => self.render_display_tab(ui),
                        LauncherTab::Audio => self.render_audio_tab(ui),
                        LauncherTab::Interface => self.render_interface_tab(ui),
                        LauncherTab::Controls => self.render_controls_tab(ui),
                        LauncherTab::PerMapOptions => self.render_per_map_tab(ui),
                        LauncherTab::Bagrada => self.render_bagrada_tab(ui),
                        LauncherTab::Server => self.render_server_tab(ui),
                        LauncherTab::Advanced => self.render_advanced_tab(ui),
                    });
            });

        if self
            .plugins_tab
            .handle_dropped_files(&ctx, self.state.game, &self.folders)
        {
            self.active_tab = LauncherTab::Plugins;
        }
        let modal_notice = self.plugins_tab.render_modals(&ctx, &self.config_dir);
        self.apply_plugins_notice(modal_notice);
        self.render_modals(&ctx);
        self.render_update_modal(&ctx);
        self.render_report_modal(&ctx);
        self.step_capture_script(&ctx);
    }
}

fn enhanced_water_label(pref: EnhancedWaterPref) -> &'static str {
    match pref {
        EnhancedWaterPref::Off => "Off",
        EnhancedWaterPref::LowDemoMaps => "Low (Configured Maps)",
        EnhancedWaterPref::LowAllMaps => "Low (All Maps)",
        EnhancedWaterPref::DemoMaps => "Enhanced (Configured Maps)",
        EnhancedWaterPref::AllMaps => "Enhanced (All Maps)",
    }
}

fn enum_combo<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &str,
    current: &mut T,
    variants: &[T],
    label_fn: fn(T) -> &'static str,
) -> bool {
    enum_combo_width(ui, id, 200.0, current, variants, label_fn)
}

fn enum_combo_width<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &str,
    width: f32,
    current: &mut T,
    variants: &[T],
    label_fn: fn(T) -> &'static str,
) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .width(width)
        .selected_text(label_fn(*current))
        .show_ui(ui, |ui| {
            for &variant in variants {
                if ui
                    .selectable_value(current, variant, label_fn(variant))
                    .changed()
                {
                    changed = true;
                }
            }
        });
    changed
}

fn enum_combo_with_tooltip<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &str,
    width: f32,
    current: &mut T,
    variants: &[T],
    label_fn: fn(T) -> &'static str,
    tooltip: &str,
) -> bool {
    let mut changed = false;
    let resp = egui::ComboBox::from_id_salt(id)
        .width(width)
        .selected_text(label_fn(*current))
        .show_ui(ui, |ui| {
            for &variant in variants {
                if ui
                    .selectable_value(current, variant, label_fn(variant))
                    .changed()
                {
                    changed = true;
                }
            }
        });
    resp.response.on_hover_text(tooltip);
    changed
}

pub fn menu_art_options(installed_plugins: &[String], current: &MenuArtPref) -> Vec<MenuArtPref> {
    let mut out = vec![MenuArtPref::Art800x600, MenuArtPref::Stock];
    for name in installed_plugins {
        if name.eq_ignore_ascii_case(mandrake_tag::tag_files::INTERFACE_800X600) {
            continue;
        }
        out.push(MenuArtPref::Plugin(name.clone()));
    }
    if matches!(current, MenuArtPref::Plugin(_)) && !out.contains(current) {
        out.push(current.clone());
    }
    out
}
