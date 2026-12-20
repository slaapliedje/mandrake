mod chrome;
mod editors;
mod m2_workspace;
mod mesh_modals;
mod modals;
mod project_ops;
#[cfg(test)]
mod tests;
mod workspace;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use egui::{
    Color32, ColorImage, CornerRadius, Key, KeyboardShortcut, Margin, Modifiers, Pos2, Rect,
    RichText, Sense, Stroke, TextureHandle, TextureOptions, Vec2,
};
use mandrake_common::FourCC;
use mandrake_tag::m3::{
    GlliTag, M3EditableMesh, TxstTag, m3_entry_tag_display_name, make_m3_entry_tag,
};

use crate::catalog::{OriginFilter, TagCatalog, TagKey, TagOrigin};
use crate::colormap_paint::ColormapCanvas;
use crate::data_dir::{
    DataDirValidation, discover_myth3_dir, normalize_myth3_dir, validate_myth3_dir,
};
use crate::defaults::{
    MVP_CREATABLE_GROUPS, TagInspection, group_display_name, inspect_tag, validate_fourcc_input,
};
use crate::importers::{
    ColormapImportOptions, DisplacementImportOptions, DisplacementTarget, MediaHeightMode,
    MediaImportOptions, apply_colormap_import_to_project, cmd_import_displacement,
    cmd_import_media_map, cmd_import_terrain_type_map, expected_colormap_dimensions,
    load_image_from_path, load_luma_from_path, save_luma_png, save_rgb_png, save_rgba_png,
};
use crate::launch::{
    LaunchOutcome, Myth2TestLaunchSpec, TestLaunchSpec, build_myth2_test_command,
    build_test_command, prepare_myth2_balance_for_launch, prepare_myth2_plugin_for_launch,
    prepare_plugin_for_launch, resolve_mandrake_binary, run_mandrake_blocking,
};
use crate::lightmap_bake::GlliLightmapBaker;
use crate::m2_target::{
    Myth2TargetContext, convert_mesh_palettes_to_native_m2, discover_myth2_dir,
    export_balance_overlay, export_m3_dependent_plugin, export_self_contained_pack,
    project_manifest, project_uses_native_m2_units, resolve_m3_maps_dir, upsert_project_manifest,
};
use crate::map_linter::{
    LintReport, LintTarget, M2LintContext, lint_mesh, lint_mesh_with_m2_target, render_linter_panel,
};
use crate::mesh_edit::{
    AxisMode, HeightLockMode, MARKER_FLAG_DETONATES_IMMEDIATELY, MARKER_FLAG_INVISIBLE,
    MARKER_FLAG_INVISIBLE_OBSERVER, MARKER_FLAG_NETGAME_TARGET, MARKER_FLAG_STONE, MESH_MAX_PIXELS,
    MESH_MIN_PIXELS, MarkerEditPatch, MeshEditTool, NETGAME_TYPE_NAMES, NewMeshSpec,
    PALETTE_FLAG_AMBIENT_LIFE, PALETTE_FLAG_HUNTED_CREATURE, PALETTE_FLAG_MAY_BE_TRADED,
    PALETTE_FLAG_MAY_USE_VETERANS, PALETTE_FLAG_MUST_USE_VETERANS, PALETTE_FLAG_UNCONTROLLABLE,
    PALETTE_TYPE_OPTIONS, angle_to_degrees, cmd_add_palette, cmd_batch_edit_markers,
    cmd_edit_palette, create_new_mesh_in_project, make_palette_entry, palette_extra_flags,
    palette_type_label, palette_type_tag_group, select_markers_for_palette, snap_mesh_pixels,
};
use crate::mesh_editor::{
    ActiveViewportDrag, ColormapAccess, M2PaletteRowInfo, M2PaletteSidebarView, MeshBottomDrawer,
    MeshEditorSession, MeshUiAction,
};
use crate::mesh_header_editor::{
    MeshHeaderModalAction, MeshHeaderModalState, render_mesh_header_window, render_tag_picker,
};
use crate::os_dialog::{pick_folder, pick_open_file, pick_open_image_file, pick_save_file};
use crate::overlays::MarkerDisplayMode;
use crate::project::{DependencyCollectSummary, PluginProject};
use crate::tag_editors::{TagEditorAction, TagEditorSession};
use crate::theme::{
    BallisticPalette, BallisticState, BallisticTheme, dark_visuals, light_visuals,
    resolve_config_dir,
};
use crate::txst_editor::{
    TxstUiAction, run_collapse_terrain_detail, txst_encode_from_image, txst_merge_rgb_and_alpha,
    txst_split_rgba,
};
use crate::undo::{MeshEditCommand, MeshSyncScope};
use crate::viewport::MeshViewport;

#[derive(Clone)]
struct OpenTab {
    key: TagKey,
    name: String,
    origin: TagOrigin,
    byte_len: usize,
    version: i16,
    inspection: TagInspection,
    textures: Vec<(String, TextureHandle)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingAction {
    NewPlugin,
    OpenPlugin,
    BuildFromLocal,
    RevertPlugin,
    M2NewPlugin,
    M2OpenPlugin,
    M2CloseTagTab(TagKey),
    Quit,
}

#[derive(Clone, Debug)]
struct EditableEntryRow {
    tag_id: String,
    team_count: i32,
    internal_name: String,
    display_name: String,
}

#[derive(Clone, Debug)]
enum ModalDialog {
    CreateTag {
        group_index: usize,
        id_input: String,
        name_input: String,
        error: Option<String>,
    },
    NewMesh {
        id_input: String,
        name_input: String,
        pixel_width: u32,
        pixel_height: u32,
        error: Option<String>,
    },
    EditMarker {
        mesh_key: TagKey,
        selected: Vec<usize>,
        single: bool,
        x_world: f32,
        y_world: f32,
        z_world: f32,
        elevation_world: f32,
        ground_y: f32,
        lock_mode: HeightLockMode,
        apply_z: bool,
        apply_elev: bool,
        yaw_deg: f32,
        apply_yaw: bool,
        pitch_deg: f32,
        apply_pitch: bool,
        roll_deg: f32,
        apply_roll: bool,
        difficulty: i16,
        apply_difficulty: bool,
        flags: [Option<bool>; 5],
    },
    EditMarkerPalette {
        mesh_key: TagKey,
        edit_index: Option<usize>,
        marker_type: i16,
        tag_id_input: String,
        tag_filter: String,
        team_index: i16,
        flags: i16,
        extra_flags: u32,
        error: Option<String>,
    },
    DuplicateTag {
        source: TagKey,
        source_name: String,
        id_input: String,
        name_input: String,
        error: Option<String>,
    },
    TagInfo {
        original: TagKey,
        id_input: String,
        name_input: String,
        error: Option<String>,
    },
    PluginProperties {
        name_input: String,
        url_input: String,
        entries: Vec<EditableEntryRow>,
        error: Option<String>,
    },
    FindDuplicates,
    DependencySummary(DependencyCollectSummary),
    UnsavedChanges {
        pending: PendingAction,
    },
    MeshHeader(Box<MeshHeaderModalState>),
    ImportColormap {
        mesh_key: TagKey,
        path: Option<PathBuf>,
        quality: u8,
        allow_resize: bool,
        error: Option<String>,
    },
    ImportDisplacement {
        mesh_key: TagKey,
        path: Option<PathBuf>,
        min_height_wu: f32,
        max_height_wu: f32,
        target_render: bool,
        target_physics: bool,
        modify_markers: bool,
        error: Option<String>,
    },
    ImportTerrainType {
        mesh_key: TagKey,
        path: Option<PathBuf>,
        error: Option<String>,
    },
    ImportMediaMap {
        mesh_key: TagKey,
        path: Option<PathBuf>,
        threshold: u8,
        constant_mode: bool,
        constant_height_wu: f32,
        min_height_wu: f32,
        max_height_wu: f32,
        clear_below: bool,
        error: Option<String>,
    },
    CollapseTerrainDetail {
        terrain_id: Option<FourCC>,
        detail_id: Option<FourCC>,
        output_id: String,
        output_name: String,
        quality: u8,
        error: Option<String>,
    },
    MergeTxstRgbAlpha {
        txst_key: TagKey,
        stack_idx: usize,
        layer_idx: usize,
        rgb_path: Option<PathBuf>,
        alpha_path: Option<PathBuf>,
        use_jpeg: bool,
        quality: u8,
        error: Option<String>,
    },
    BakeLightmap {
        mesh_key: TagKey,
        error: Option<String>,
    },
    About,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImageModalPickTarget {
    Colormap,
    Displacement,
    TerrainType,
    MediaMap,
    MergeRgb,
    MergeAlpha,
}

enum PickerRequest {
    Myth3Folder(Option<PathBuf>),
    Myth2Folder(Option<PathBuf>),
    OpenPlugin(Option<PathBuf>),
    SavePlugin {
        path: Option<PathBuf>,
        after: Option<PendingAction>,
    },
    ExportM2DependentPlugin(Option<PathBuf>),
    ExportM2SelfContainedPack(Option<PathBuf>),
    ExportM2BalanceOverlay {
        mesh_key: TagKey,
        path: Option<PathBuf>,
    },
    ImportMapActions {
        mesh_key: TagKey,
        path: Option<PathBuf>,
    },
    ExportMapActions {
        mesh_key: TagKey,
        path: Option<PathBuf>,
    },
    ModalImage {
        target: ImageModalPickTarget,
        path: Option<PathBuf>,
    },
    TxstImportLayer {
        txst_key: TagKey,
        stack_idx: usize,
        layer_idx: usize,
        path: Option<PathBuf>,
    },
    TxstExportLayer {
        txst_key: TagKey,
        stack_idx: usize,
        layer_idx: usize,
        path: Option<PathBuf>,
    },
    TxstSplitRgba {
        txst_key: TagKey,
        stack_idx: usize,
        layer_idx: usize,
        rgb_path: Option<PathBuf>,
    },
    GrspPickMask {
        grsp_key: TagKey,
        slot_idx: usize,
        path: Option<PathBuf>,
    },
    ExportBakedLightmap {
        mesh_key: TagKey,
        path: Option<PathBuf>,
    },
    OpenM2Plugin(Option<PathBuf>),
    SaveM2Plugin {
        path: Option<PathBuf>,
        after: Option<PendingAction>,
    },
    OpenM2Preset(Option<PathBuf>),
    SaveM2Preset {
        path: Option<PathBuf>,
        after: Option<PendingAction>,
    },
}

struct RunningMandrake {
    rx: Receiver<LaunchOutcome>,
    command_display: String,
    temp_plugin: Option<PathBuf>,
    temp_dir: Option<PathBuf>,
}

struct LightmapBakeJobInputs {
    mesh: mandrake_tag::mesh::MeshTag,
    light: mandrake_view::m3::M3GlobalLight,
    options: crate::lightmap_bake::LightmapBakeOptions,
    local_lights: Vec<crate::lightmap_bake::BakedLocalLight>,
    scenery_casters: Vec<crate::lightmap_bake::SceneryShadowCaster>,
}

enum LightmapBakeJobOutcome {
    Preview {
        mesh_key: TagKey,
        options: crate::lightmap_bake::LightmapBakeOptions,
        baked: crate::lightmap_bake::BakedLightmap,
    },
    BakeToColormap {
        mesh_key: TagKey,
        txst_key: TagKey,
        options: crate::lightmap_bake::LightmapBakeOptions,
        baked: crate::lightmap_bake::BakedLightmap,
        patches: Vec<crate::colormap_paint::DirtyTilePatch>,
        canvas: ColormapCanvas,
        encoded_txst: Option<Vec<u8>>,
    },
    Error {
        mesh_key: TagKey,
        canvas: Option<ColormapCanvas>,
        message: String,
    },
}

struct RunningLightmapBake {
    mesh_key: TagKey,
    label: &'static str,
    rx: Receiver<LightmapBakeJobOutcome>,
}

struct CachedCatalogGroup {
    group: FourCC,
    items: Vec<(TagKey, String, TagOrigin)>,
}

struct CatalogGroupCache {
    catalog_generation: u64,
    search_query: String,
    origin_filter: OriginFilter,
    groups: Vec<CachedCatalogGroup>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct M2PaletteSidebarCacheKey {
    mesh_key: TagKey,
    scene_revision: u64,
    catalog_generation: u64,
    native_m2: bool,
}

struct M2PaletteSidebarCache {
    key: M2PaletteSidebarCacheKey,
    view: M2PaletteSidebarView,
}

type CaptureSlot = Arc<Mutex<Option<Result<(), String>>>>;

struct CaptureScript {
    out_dir: PathBuf,
    stage: u8,
    settle_frames: u8,
    mesh_key: Option<TagKey>,
    pending_save: Option<CaptureSlot>,
}

impl CaptureScript {
    fn new(out_dir: PathBuf) -> Self {
        Self {
            out_dir,
            stage: 0,
            settle_frames: 4,
            mesh_key: None,
            pending_save: None,
        }
    }
}

pub struct BallisticApp {
    config_dir: Option<PathBuf>,
    saved_theme: BallisticTheme,
    active_theme: BallisticTheme,
    game_dir: Option<PathBuf>,
    validation: DataDirValidation,
    catalog: Option<TagCatalog>,
    catalog_generation: u64,
    catalog_group_cache: Option<CatalogGroupCache>,
    project: PluginProject,
    mandrake_bin: PathBuf,
    search_query: String,
    focus_search: bool,
    origin_filter: OriginFilter,
    project_search: String,
    show_all_tags_panel: bool,
    show_active_plugin_panel: bool,
    selected_catalog_tag: Option<TagKey>,
    selected_project_tag: Option<TagKey>,
    open_tabs: Vec<OpenTab>,
    active_tab: Option<usize>,
    modal: Option<ModalDialog>,
    status_message: String,
    error_banner: Option<String>,
    launch_error_detail: Option<String>,
    picker_rx: Option<Receiver<PickerRequest>>,
    running: Option<RunningMandrake>,
    lightmap_bake: Option<RunningLightmapBake>,
    allow_close: bool,
    viewport: MeshViewport,
    mesh_sessions: HashMap<TagKey, MeshEditorSession>,
    tag_editors: HashMap<TagKey, TagEditorSession>,
    catalog_revision: u64,
    editor_game: crate::theme::EditorGame,
    m2_studio: m2_workspace::M2StudioAppState,
    m2_target_mode: bool,
    myth2_dir: Option<PathBuf>,
    m2_context: Option<Myth2TargetContext>,
    m2_status_error: Option<String>,
    m2_sprites_synced_key: Option<(TagKey, u64, bool)>,
    m2_palette_sidebar_cache: Option<M2PaletteSidebarCache>,
    #[cfg(test)]
    m2_palette_sidebar_rebuilds: u64,
    capture: Option<CaptureScript>,
}

impl BallisticApp {
    pub fn new(initial_game_dir: Option<PathBuf>, initial_plugin: Option<PathBuf>) -> Self {
        Self::new_with_options(initial_game_dir, initial_plugin, None, None, None)
    }

    pub fn new_with_wgpu(
        initial_game_dir: Option<PathBuf>,
        initial_plugin: Option<PathBuf>,
        wgpu_state: Option<egui_wgpu::RenderState>,
    ) -> Self {
        Self::new_with_options(initial_game_dir, initial_plugin, wgpu_state, None, None)
    }

    pub fn new_with_options(
        initial_game_dir: Option<PathBuf>,
        initial_plugin: Option<PathBuf>,
        wgpu_state: Option<egui_wgpu::RenderState>,
        theme_override: Option<BallisticTheme>,
        capture_ui_dir: Option<PathBuf>,
    ) -> Self {
        let config_dir = resolve_config_dir();
        let saved_state = config_dir
            .as_deref()
            .map(BallisticState::load)
            .unwrap_or_default();
        let saved_theme = saved_state.theme;
        let active_theme = theme_override.unwrap_or(saved_theme);
        let initial_m2_mode = saved_state.m2_target_mode;
        let initial_editor_game = saved_state.editor_game;
        let initial_m2_dir = saved_state.myth2_dir.or_else(discover_myth2_dir);
        let game_dir = initial_game_dir
            .map(|p| normalize_myth3_dir(&p))
            .or_else(discover_myth3_dir);
        let mandrake_bin = resolve_mandrake_binary();

        let mut app = Self {
            config_dir,
            saved_theme,
            active_theme,
            game_dir: None,
            validation: DataDirValidation::Unconfigured,
            catalog: None,
            catalog_generation: 0,
            catalog_group_cache: None,
            project: PluginProject::new_empty(),
            mandrake_bin,
            search_query: String::new(),
            focus_search: false,
            origin_filter: OriginFilter::All,
            project_search: String::new(),
            show_all_tags_panel: true,
            show_active_plugin_panel: true,
            selected_catalog_tag: None,
            selected_project_tag: None,
            open_tabs: Vec::new(),
            active_tab: None,
            modal: None,
            status_message: "Ready".to_owned(),
            error_banner: None,
            launch_error_detail: None,
            picker_rx: None,
            running: None,
            lightmap_bake: None,
            allow_close: false,
            viewport: MeshViewport::new(wgpu_state),
            mesh_sessions: HashMap::new(),
            tag_editors: HashMap::new(),
            catalog_revision: 1,
            editor_game: crate::theme::EditorGame::Myth3,
            m2_studio: m2_workspace::M2StudioAppState::default(),
            m2_target_mode: false,
            myth2_dir: initial_m2_dir,
            m2_context: None,
            m2_status_error: None,
            m2_sprites_synced_key: None,
            m2_palette_sidebar_cache: None,
            #[cfg(test)]
            m2_palette_sidebar_rebuilds: 0,
            capture: capture_ui_dir.map(CaptureScript::new),
        };

        if let Some(dir) = game_dir {
            app.set_game_dir(dir);
        }
        if let Some(plugin_path) = initial_plugin {
            app.open_plugin_path(&plugin_path);
        }
        if initial_m2_mode {
            app.set_m2_target_mode_internal(true, false);
        }
        if initial_editor_game == crate::theme::EditorGame::Myth2 {
            app.set_editor_game_internal(initial_editor_game, false);
        }

        app
    }

    pub fn apply_active_theme(&self, ctx: &egui::Context) {
        ctx.set_theme(self.active_theme.to_egui_preference());
    }

    pub fn select_theme(&mut self, ctx: &egui::Context, theme: BallisticTheme) {
        self.active_theme = theme;
        self.saved_theme = theme;
        ctx.set_theme(theme.to_egui_preference());
        self.save_ballistic_state();
    }

    pub fn set_config_dir(&mut self, dir: Option<PathBuf>) {
        self.config_dir = dir;
    }

    pub(super) fn save_ballistic_state(&mut self) {
        if let Some(dir) = self.config_dir.as_deref() {
            let state = BallisticState {
                theme: self.saved_theme,
                editor_game: self.editor_game,
                m2_target_mode: self.m2_target_mode,
                myth2_dir: self.myth2_dir.clone(),
            };
            if let Err(err) = state.save(dir) {
                self.error_banner = Some(format!("Failed to save ballistic.toml: {err}"));
            }
        }
    }

    pub fn is_m2_target_mode(&self) -> bool {
        self.m2_target_mode
    }

    pub fn myth2_context(&self) -> Option<&Myth2TargetContext> {
        self.m2_context.as_ref()
    }

    pub fn set_myth2_dir(&mut self, dir: PathBuf) {
        self.myth2_dir = Some(dir.clone());
        self.m2_sprites_synced_key = None;
        self.invalidate_m2_palette_sidebar_cache();
        if self.editor_game == crate::theme::EditorGame::Myth2 {
            self.reload_m2_catalog(&dir);
        }
        if self.m2_target_mode {
            self.load_myth2_context(&dir);
            self.mark_all_mesh_lints_dirty();
        }
        self.save_ballistic_state();
    }

    pub fn set_m2_target_mode(&mut self, enabled: bool) {
        self.set_m2_target_mode_internal(enabled, true);
    }

    fn set_m2_target_mode_internal(&mut self, enabled: bool, persist: bool) {
        if self.m2_target_mode == enabled && (!enabled || self.m2_context.is_some()) {
            return;
        }
        self.m2_target_mode = enabled;
        self.m2_sprites_synced_key = None;
        self.invalidate_m2_palette_sidebar_cache();
        if enabled {
            if self.myth2_dir.is_none() {
                self.myth2_dir = discover_myth2_dir();
            }
            if let Some(dir) = self.myth2_dir.clone() {
                self.load_myth2_context(&dir);
            } else {
                self.m2_context = None;
                self.m2_status_error = Some(
                    "Myth II data folder not found. Use File -> Select Myth II Folder... to enable unit picking & 2D sprites."
                        .to_owned(),
                );
            }
            self.status_message = if let Some(ctx) = &self.m2_context {
                format!(
                    "Myth II Target Mode enabled ({} Myth II units indexed)",
                    ctx.units().len()
                )
            } else {
                "Myth II Target Mode enabled (select Myth II folder to load units)".to_owned()
            };
        } else {
            self.viewport.sync_m2_unit_sprites(false, None, None, false);
            self.m2_status_error = None;
            self.status_message =
                "Myth II Target Mode disabled (standard Myth III mode)".to_owned();
        }
        self.mark_all_mesh_lints_dirty();
        if persist {
            self.save_ballistic_state();
        }
    }

    fn load_myth2_context(&mut self, dir: &Path) {
        self.invalidate_m2_palette_sidebar_cache();
        match Myth2TargetContext::load(dir) {
            Ok(ctx) => {
                self.m2_status_error = None;
                self.status_message = format!(
                    "Loaded {} Myth II units from {}",
                    ctx.units().len(),
                    dir.display()
                );
                self.m2_context = Some(ctx);
            }
            Err(err) => {
                self.m2_context = None;
                self.m2_status_error = Some(format!("Myth II archive error: {err}"));
            }
        }
    }

    pub(super) fn invalidate_m2_palette_sidebar_cache(&mut self) {
        self.m2_palette_sidebar_cache = None;
    }

    pub(super) fn ensure_m2_palette_sidebar_view(
        &mut self,
        mesh_key: TagKey,
        mesh: &mandrake_tag::mesh::MeshTag,
    ) {
        if !self.m2_target_mode {
            self.m2_palette_sidebar_cache = None;
            return;
        }
        let Some(m2_ctx) = self.m2_context.as_ref() else {
            self.m2_palette_sidebar_cache = None;
            return;
        };
        let native_m2 = project_uses_native_m2_units(&self.project, mesh_key.id);
        let key = M2PaletteSidebarCacheKey {
            mesh_key,
            scene_revision: self.catalog_revision,
            catalog_generation: self.catalog_generation,
            native_m2,
        };
        let needs_rebuild = self
            .m2_palette_sidebar_cache
            .as_ref()
            .is_none_or(|c| c.key != key);
        if !needs_rebuild {
            return;
        }
        let m3_arch = self.project.effective_archive(self.catalog.as_ref()).ok();
        let budgets = m2_ctx.compute_team_budgets(mesh, m3_arch.as_ref(), native_m2);
        let imbalance = mandrake_m3_in_m2::check_team_point_imbalance(
            &budgets,
            M2LintContext::DEFAULT_TEAM_IMBALANCE_THRESHOLD,
        );
        let mut unit_rows = HashMap::new();
        for b in &budgets {
            for entry in &b.entries {
                let is_missing = native_m2
                    && m2_ctx
                        .archive()
                        .find_tag_by_id(FourCC(*b"unit"), entry.original_tag)
                        .is_none();
                unit_rows.insert(
                    entry.palette_index,
                    M2PaletteRowInfo {
                        original_tag: entry.original_tag,
                        resolved_m2_tag: entry.resolved_m2_tag,
                        unit_name: entry.unit_name.clone(),
                        point_cost: entry.point_cost,
                        is_missing,
                    },
                );
            }
        }
        #[cfg(test)]
        {
            self.m2_palette_sidebar_rebuilds = self.m2_palette_sidebar_rebuilds.wrapping_add(1);
        }
        self.m2_palette_sidebar_cache = Some(M2PaletteSidebarCache {
            key,
            view: M2PaletteSidebarView {
                budgets,
                imbalance,
                native_m2_units: native_m2,
                unit_rows,
            },
        });
    }

    pub(super) fn sync_viewport_m2_sprites(&mut self, mesh_key: TagKey) {
        let rev = self.catalog_revision;
        let enabled = self.m2_target_mode;
        if self.m2_sprites_synced_key == Some((mesh_key, rev, enabled)) {
            return;
        }
        if !enabled {
            self.viewport.sync_m2_unit_sprites(false, None, None, false);
            self.m2_sprites_synced_key = Some((mesh_key, rev, false));
            return;
        }
        let native_m2 = project_uses_native_m2_units(&self.project, mesh_key.id);
        let m3_archive = self.project.effective_archive(self.catalog.as_ref()).ok();
        self.viewport.sync_m2_unit_sprites(
            true,
            self.m2_context.as_mut(),
            m3_archive.as_ref(),
            native_m2,
        );
        self.m2_sprites_synced_key = Some((mesh_key, rev, true));
    }

    pub fn active_theme(&self) -> BallisticTheme {
        self.active_theme
    }

    pub fn viewport(&self) -> &MeshViewport {
        &self.viewport
    }

    pub fn viewport_mut(&mut self) -> &mut MeshViewport {
        &mut self.viewport
    }

    pub fn project_mut(&mut self) -> &mut PluginProject {
        &mut self.project
    }

    pub fn open_tab(&mut self, ctx: &egui::Context, key: TagKey) {
        self.open_or_focus_tab(ctx, key);
    }

    pub fn mesh_session(&self, key: TagKey) -> Option<&MeshEditorSession> {
        self.mesh_sessions.get(&key)
    }

    pub fn mesh_session_mut(&mut self, key: TagKey) -> Option<&mut MeshEditorSession> {
        self.mesh_sessions.get_mut(&key)
    }

    pub fn is_mesh_header_modal_open(&self) -> bool {
        matches!(self.modal, Some(ModalDialog::MeshHeader(_)))
    }

    pub fn is_bake_lightmap_modal_open(&self) -> bool {
        matches!(self.modal, Some(ModalDialog::BakeLightmap { .. }))
    }

    pub fn status_message(&self) -> &str {
        &self.status_message
    }

    pub fn error_banner(&self) -> Option<&str> {
        self.error_banner.as_deref()
    }

    fn bump_scene_revision(&mut self) {
        self.catalog_revision = self.catalog_revision.wrapping_add(1);
    }

    pub fn configure_style(ctx: &egui::Context) {
        ctx.set_visuals_of(egui::Theme::Dark, dark_visuals());
        ctx.set_visuals_of(egui::Theme::Light, light_visuals());
        ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = Vec2::new(6.0, 4.0);
            style.spacing.button_padding = Vec2::new(8.0, 4.0);
            style.spacing.interact_size.y = 22.0;
        });
    }

    pub fn render_root_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_background_tasks(&ctx);
        self.handle_shortcuts(&ctx);
        let palette = BallisticPalette::for_ui(ui);

        egui::Panel::top("ballistic_menu_bar")
            .frame(
                egui::Frame::new()
                    .fill(palette.chrome_bg)
                    .inner_margin(Margin::symmetric(8, 4))
                    .stroke(Stroke::new(1.0, palette.chrome_border)),
            )
            .show(ui, |ui| {
                self.render_menu_bar(ui);
            });

        egui::Panel::top("ballistic_toolbar")
            .frame(
                egui::Frame::new()
                    .fill(palette.toolbar_bg)
                    .inner_margin(Margin::symmetric(10, 6))
                    .stroke(Stroke::new(1.0, palette.chrome_border)),
            )
            .show(ui, |ui| {
                if self.editor_game == crate::theme::EditorGame::Myth2 {
                    self.render_m2_toolbar(ui);
                } else {
                    self.render_toolbar(ui);
                }
            });

        egui::Panel::bottom("ballistic_status_bar")
            .frame(
                egui::Frame::new()
                    .fill(palette.chrome_bg)
                    .inner_margin(Margin::symmetric(10, 4))
                    .stroke(Stroke::new(1.0, palette.chrome_border)),
            )
            .show(ui, |ui| {
                self.render_status_bar(ui);
            });

        if self.show_all_tags_panel {
            egui::Panel::left("ballistic_all_tags")
                .default_size(240.0)
                .size_range(180.0..=480.0)
                .frame(
                    egui::Frame::new()
                        .fill(palette.panel_bg)
                        .inner_margin(Margin::same(10))
                        .stroke(Stroke::new(1.0, palette.chrome_border)),
                )
                .show(ui, |ui| {
                    if self.editor_game == crate::theme::EditorGame::Myth2 {
                        self.render_m2_catalog_panel(ui);
                    } else {
                        self.render_catalog_panel(ui);
                    }
                });
        }

        if self.editor_game == crate::theme::EditorGame::Myth2 {
            if self.m2_studio.show_preset_studio {
                egui::Panel::right("ballistic_m2_preset_studio")
                    .default_size(310.0)
                    .size_range(240.0..=480.0)
                    .frame(
                        egui::Frame::new()
                            .fill(palette.panel_bg)
                            .inner_margin(Margin::same(10))
                            .stroke(Stroke::new(1.0, palette.chrome_border)),
                    )
                    .show(ui, |ui| {
                        self.render_m2_preset_studio_panel(ui);
                    });
            }
        } else if self.show_active_plugin_panel {
            egui::Panel::right("ballistic_active_plugin")
                .default_size(240.0)
                .size_range(180.0..=480.0)
                .frame(
                    egui::Frame::new()
                        .fill(palette.panel_bg)
                        .inner_margin(Margin::same(10))
                        .stroke(Stroke::new(1.0, palette.chrome_border)),
                )
                .show(ui, |ui| {
                    self.render_project_panel(ui);
                });
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(palette.canvas_bg)
                    .inner_margin(Margin::same(12)),
            )
            .show(ui, |ui| {
                if self.editor_game == crate::theme::EditorGame::Myth2 {
                    self.render_m2_central_workspace(ui);
                } else {
                    self.render_central_workspace(ui);
                }
            });

        self.render_modals(&ctx);
    }

    fn ensure_capture_mesh(&mut self, ctx: &egui::Context) -> TagKey {
        if let Some(catalog) = self.catalog.as_ref() {
            let preferred = TagKey::new(FourCC(*b"mesh"), FourCC(*b"02ci"));
            if catalog.get(preferred).is_some() {
                self.open_or_focus_tab(ctx, preferred);
                return preferred;
            }
            let meshes = catalog.filter_tags("", Some(FourCC(*b"mesh")), None);
            if let Some(first) = meshes.first() {
                let key = first.key;
                self.open_or_focus_tab(ctx, key);
                return key;
            }
        }
        let key = TagKey::new(FourCC(*b"mesh"), FourCC(*b"cap1"));
        if !self.project.contains(key)
            && let Ok(created) =
                self.project
                    .create_tag(FourCC(*b"mesh"), FourCC(*b"cap1"), "Capture Mesh")
            && let Ok(mut editable) = M3EditableMesh::new_flat(1, 1)
        {
            for r in 8..24usize {
                for c in 8..24usize {
                    let idx = r * 32 + c;
                    editable.mesh.cells[idx].physical_height = -256;
                    editable.mesh.cells[idx].media_height = 128;
                    editable.mesh.cells[idx].flags = 0x1800 | (1 << 4) | 1;
                }
            }
            if let Ok(sample_actions) = crate::map_script::compile_map_actions(
                r#"
action 1 none {
    deactivates: on_trigger
    flags: initially_active
    string 'name' = "Mission Setup\0"
}
action 2 'move' {
    deactivates: on_success
    flags: initially_active, activates_only_once
    delay: 60..30
    indent: 1
    string 'name' = "Advance Patrol\0"
    monster 'subj' = [10001, 10002]
    point2d 'wayp' = [(8192, 8192), (10240, 9216)]
    angle 'faci' = [90deg]
    action 'acos' = [3]
}
action 3 'endg' {
    deactivates: on_execution
    indent: 1
    string 'name' = "Victory Trigger\0"
    flag 'vict' = [true]
}
"#,
            ) {
                editable.map_actions = sample_actions;
            }
            if let Ok(bytes) = editable.to_bytes() {
                self.project.replace_tag_data(created, bytes);
            }
        }
        self.open_or_focus_tab(ctx, key);
        key
    }

    fn ensure_capture_mesh_preferred(
        &mut self,
        ctx: &egui::Context,
        preferred_id: FourCC,
    ) -> TagKey {
        if let Some(catalog) = self.catalog.as_ref() {
            let preferred = TagKey::new(FourCC(*b"mesh"), preferred_id);
            if catalog.get(preferred).is_some() {
                self.open_or_focus_tab(ctx, preferred);
                return preferred;
            }
        }
        self.ensure_capture_mesh(ctx)
    }

    fn step_capture_script(&mut self, ctx: &egui::Context) {
        let Some(mut script) = self.capture.take() else {
            return;
        };

        if self.m2_target_mode {
            if script.stage == 0 && script.mesh_key.is_none() {
                let mesh_key = self.ensure_capture_mesh_preferred(ctx, FourCC(*b"10ph"));
                self.ensure_mesh_session(mesh_key);
                script.mesh_key = Some(mesh_key);
                self.show_all_tags_panel = false;
                self.show_active_plugin_panel = false;
                self.viewport.options.show_terrain_type = false;
                if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                    session.show_palette_sidebar = true;
                    session.bottom_drawer = MeshBottomDrawer::None;
                }
                script.settle_frames = 5;
            }
            if script.stage == 0
                && script.settle_frames == 2
                && let Some(mesh_key) = script.mesh_key
                && let Some(session) = self.mesh_sessions.get(&mesh_key)
                && let Some(first_unit) = session.editable.mesh.markers.iter().find(|m| {
                    m.marker_type == mandrake_tag::mesh::MarkerPaletteEntry::TYPE_UNIT
                        && (m.flags & MARKER_FLAG_INVISIBLE) == 0
                })
            {
                let half_w = f32::from(session.editable.mesh.cell_width) * 0.5;
                let half_d = f32::from(session.editable.mesh.cell_height) * 0.5;
                let col = first_unit.x as f32 / 512.0;
                let row = first_unit.y as f32 / 512.0;
                let gy = session.editable.mesh.terrain_height_at(col, row);
                self.viewport.camera.target = [half_w - col, gy, row - half_d];
                self.viewport.camera.distance = 11.0;
                self.viewport.camera.pitch = 0.45;
                self.viewport.mark_dirty();
            }

            if let Some(slot) = &script.pending_save {
                self.viewport.poll_wgpu_device();
                let done = slot.lock().ok().and_then(|mut g| g.take());
                if let Some(result) = done {
                    script.pending_save = None;
                    if let Err(err) = result {
                        tracing::error!("capture error: {err}");
                        eprintln!("capture error: {err}");
                    }
                    script.stage += 1;
                    match script.stage {
                        1 => {
                            if let Some(mesh_key) = script.mesh_key {
                                self.copy_tag_to_project(ctx, mesh_key);
                                self.ensure_mesh_session(mesh_key);
                                let unit_pal_idx =
                                    self.mesh_sessions.get(&mesh_key).and_then(|s| {
                                        s.editable.mesh.palettes.iter().position(|p| {
                                            p.marker_type
                                                == mandrake_tag::mesh::MarkerPaletteEntry::TYPE_UNIT
                                        })
                                    });
                                self.open_palette_modal(mesh_key, unit_pal_idx);
                            }
                            script.settle_frames = 3;
                        }
                        2 => {
                            self.modal = None;
                            if let Some(mesh_key) = script.mesh_key {
                                if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                                    session.show_palette_sidebar = true;
                                }
                                self.open_problems_drawer(mesh_key);
                            }
                            script.settle_frames = 3;
                        }
                        _ => {
                            self.allow_close = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            return;
                        }
                    }
                }
                self.capture = Some(script);
                ctx.request_repaint();
                return;
            }

            if script.settle_frames > 0 {
                script.settle_frames -= 1;
                self.capture = Some(script);
                ctx.request_repaint();
                return;
            }

            let filename = match script.stage {
                0 => "01_m2_target_viewport_and_budgets.png",
                1 => "02_m2_unit_picker_modal.png",
                _ => "03_m2_linter_problems.png",
            };
            let out_path = script.out_dir.join(filename);
            let slot: CaptureSlot = Arc::new(Mutex::new(None));
            let slot_cb = Arc::clone(&slot);
            let repaint_ctx = ctx.clone();
            let cb = egui::ScreenshotCallback::new(move |image: Arc<egui::ColorImage>| {
                let width = image.resolution()[0] as u32;
                let height = image.resolution()[1] as u32;
                let mut rgba = Vec::with_capacity(image.pixels().len() * 4);
                for p in image.pixels() {
                    rgba.extend_from_slice(&p.to_array());
                }
                let res = out_path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .map_err(|e| format!("{e}"))
                    .and_then(|()| {
                        save_rgba_png(&out_path, width, height, &rgba).map_err(|e| format!("{e}"))
                    });
                if let Ok(mut guard) = slot_cb.lock() {
                    *guard = Some(res);
                }
                repaint_ctx.request_repaint();
            });
            script.pending_save = Some(slot);
            self.capture = Some(script);
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(cb));
            ctx.request_repaint();
            return;
        }

        if let Some(slot) = &script.pending_save {
            self.viewport.poll_wgpu_device();
            let done = slot.lock().ok().and_then(|mut g| g.take());
            if let Some(result) = done {
                script.pending_save = None;
                if let Err(err) = result {
                    tracing::error!("capture error: {err}");
                    eprintln!("capture error: {err}");
                }
                script.stage += 1;
                match script.stage {
                    1 => {
                        let mesh_key = self.ensure_capture_mesh(ctx);
                        self.ensure_mesh_session(mesh_key);
                        script.mesh_key = Some(mesh_key);
                        self.show_active_plugin_panel = false;
                        self.viewport.options.show_terrain_type = true;
                        if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                            session.show_palette_sidebar = true;
                            session.open_map_actions_docked();
                            if let Some(rich_idx) = session
                                .editable
                                .map_actions
                                .actions
                                .iter()
                                .position(|a| a.parameters.len() >= 3)
                            {
                                session.map_actions_ui.selected_action = Some(rich_idx);
                            }
                        }
                        script.settle_frames = 2;
                    }
                    2 => {
                        self.show_active_plugin_panel = true;
                        self.viewport.options.show_terrain_type = false;
                        if let Some(mesh_key) = script.mesh_key
                            && let Some(session) = self.mesh_sessions.get_mut(&mesh_key)
                        {
                            session.show_palette_sidebar = false;
                            session.close_map_actions();
                            session.bottom_drawer = MeshBottomDrawer::Details;
                        }
                        script.settle_frames = 2;
                    }
                    3 => {
                        self.show_active_plugin_panel = false;
                        self.viewport.options.show_terrain_type = false;
                        if let Some(mesh_key) = script.mesh_key
                            && let Some(session) = self.mesh_sessions.get_mut(&mesh_key)
                        {
                            session.show_palette_sidebar = false;
                            session.bottom_drawer = MeshBottomDrawer::None;
                            session.open_map_actions_popout();
                            if let Some(rich_idx) = session
                                .editable
                                .map_actions
                                .actions
                                .iter()
                                .position(|a| a.parameters.len() >= 3)
                            {
                                session.map_actions_ui.selected_action = Some(rich_idx);
                            }
                        }
                        script.settle_frames = 2;
                    }
                    4 => {
                        self.show_active_plugin_panel = false;
                        self.viewport.options.show_terrain_type = false;
                        if let Some(mesh_key) = script.mesh_key {
                            if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                                session.show_palette_sidebar = false;
                                session.close_map_actions();
                                session.set_tool(MeshEditTool::ColormapPaint);
                            }
                            self.open_problems_drawer(mesh_key);
                        }
                        script.settle_frames = 2;
                    }
                    5 => {
                        self.show_active_plugin_panel = false;
                        self.viewport.options.show_terrain_type = false;
                        if let Some(mesh_key) = script.mesh_key {
                            if let Some(session) = self.mesh_sessions.get_mut(&mesh_key) {
                                session.bottom_drawer = MeshBottomDrawer::None;
                                session.set_tool(MeshEditTool::ColormapPaint);
                            }
                            self.open_bake_lightmap_modal(mesh_key);
                        }
                        script.settle_frames = 2;
                    }
                    _ => {
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        return;
                    }
                }
            }
            self.capture = Some(script);
            ctx.request_repaint();
            return;
        }

        if script.settle_frames > 0 {
            script.settle_frames -= 1;
            self.capture = Some(script);
            ctx.request_repaint();
            return;
        }

        let filename = match script.stage {
            0 => "01_welcome.png",
            1 => "02_mesh_editor.png",
            2 => "03_mesh_details.png",
            3 => "04_map_actions.png",
            4 => "05_colormap_problems.png",
            _ => "06_bake_lightmap_modal.png",
        };
        let out_path = script.out_dir.join(filename);
        let slot: CaptureSlot = Arc::new(Mutex::new(None));
        let slot_cb = Arc::clone(&slot);
        let repaint_ctx = ctx.clone();
        let cb = egui::ScreenshotCallback::new(move |image: Arc<egui::ColorImage>| {
            let width = image.resolution()[0] as u32;
            let height = image.resolution()[1] as u32;
            let mut rgba = Vec::with_capacity(image.pixels().len() * 4);
            for p in image.pixels() {
                rgba.extend_from_slice(&p.to_array());
            }
            let res = out_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map_or(Ok(()), std::fs::create_dir_all)
                .map_err(|e| format!("{e}"))
                .and_then(|()| {
                    save_rgba_png(&out_path, width, height, &rgba).map_err(|e| format!("{e}"))
                });
            if let Ok(mut guard) = slot_cb.lock() {
                *guard = Some(res);
            }
            repaint_ctx.request_repaint();
        });
        script.pending_save = Some(slot);
        self.capture = Some(script);
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(cb));
        ctx.request_repaint();
    }
}

impl eframe::App for BallisticApp {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {}

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.render_root_ui(ui);
        self.step_capture_script(&ctx);
    }
}

fn badge(ui: &mut egui::Ui, text: &str, fill: Color32, text_color: Color32) {
    egui::Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().color(text_color));
        });
}

fn format_bytes(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}
