use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use egui::{Color32, CornerRadius, Key, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use mandrake_common::FourCC;
use mandrake_tag::TagArchive;
use mandrake_tag::m3::{M3EditableMesh, M3MeshTag, TxstTag};
use mandrake_view::landscape::PixelRect;

use crate::camera::{CameraMoveInput, EditorCamera, world_to_cell_coords};
use crate::catalog::TagKey;
use crate::m2_studio::catalog::{M2Catalog, M2PluginProject};
use crate::m2_studio::preset::{M2PresetFogMode, M2PresetState};
use crate::m2_studio::scene::{M2SceneStats, M2ViewportScene};
use crate::m2_target::Myth2TargetContext;
use crate::mesh_edit::{AxisMode, BrushShape};
use crate::overlays::{
    BrushCursorOverlay, GridOverlayKind, MarkerDisplayMode, TERRAIN_TYPES, ViewportDisplayOptions,
};
use crate::picking::project_world_to_viewport;
use crate::scene::{BallisticMeshScene, SceneStats, load_ballistic_helper_archive};
use crate::theme::BallisticPalette;
use crate::undo::MeshSyncScope;

pub const MAX_GPU_RENDER_INTERVAL: Duration = Duration::from_nanos(16_666_667);
const WATER_ANIMATION_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CameraRenderKey {
    target_bits: [u32; 3],
    distance_bits: u32,
    yaw_bits: u32,
    pitch_bits: u32,
    fov_y_bits: u32,
    near_bits: u32,
    far_bits: u32,
}

impl CameraRenderKey {
    fn from_camera(camera: &EditorCamera) -> Self {
        Self {
            target_bits: [
                camera.target[0].to_bits(),
                camera.target[1].to_bits(),
                camera.target[2].to_bits(),
            ],
            distance_bits: camera.distance.to_bits(),
            yaw_bits: camera.yaw.to_bits(),
            pitch_bits: camera.pitch.to_bits(),
            fov_y_bits: camera.fov_y.to_bits(),
            near_bits: camera.near.to_bits(),
            far_bits: camera.far.to_bits(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BrushCursorKey {
    center_col_bits: u32,
    center_row_bits: u32,
    radius_bits: u32,
    softness_bits: u32,
    shape: BrushShape,
    grid_kind: GridOverlayKind,
    default_media_height: i16,
    color_bits: [u32; 4],
}

impl BrushCursorKey {
    fn from_overlay(cursor: &BrushCursorOverlay) -> Self {
        Self {
            center_col_bits: cursor.center_col.to_bits(),
            center_row_bits: cursor.center_row.to_bits(),
            radius_bits: cursor.radius.to_bits(),
            softness_bits: cursor.softness.to_bits(),
            shape: cursor.shape,
            grid_kind: cursor.grid_kind,
            default_media_height: cursor.default_media_height,
            color_bits: [
                cursor.color[0].to_bits(),
                cursor.color[1].to_bits(),
                cursor.color[2].to_bits(),
                cursor.color[3].to_bits(),
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OverlaySignature {
    brush: Option<BrushCursorKey>,
    selected_cells: (usize, u64, u64),
    selected_markers: (usize, u64, u64),
    grid_kind: GridOverlayKind,
    axis_mode: AxisMode,
}

fn hash_index_set(set: &HashSet<usize>) -> (usize, u64, u64) {
    let mut xor_acc = 0u64;
    let mut sum_acc = 0u64;
    for &idx in set {
        let mut v = idx as u64;
        v ^= v >> 30;
        v = v.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        v ^= v >> 27;
        v = v.wrapping_mul(0x94d0_49bb_1331_11eb);
        v ^= v >> 31;
        xor_acc ^= v;
        sum_acc = sum_acc.wrapping_add(v);
    }
    (set.len(), xor_acc, sum_acc)
}

pub(crate) fn remaining_gpu_render_delay(
    last_gpu_render: Option<Instant>,
    now: Instant,
    min_interval: Duration,
) -> Option<Duration> {
    let prev = last_gpu_render?;
    let elapsed = now.saturating_duration_since(prev);
    if elapsed < min_interval {
        Some(min_interval - elapsed)
    } else {
        None
    }
}

pub struct OffscreenTarget {
    inner: mandrake_render::OffscreenTarget,
    pub color_srgb: wgpu::TextureView,
    pub color_unorm: wgpu::TextureView,
    pub depth: wgpu::TextureView,
    pub size: (u32, u32),
}

impl OffscreenTarget {
    pub fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let inner = mandrake_render::OffscreenTarget::new(
            device,
            (width, height),
            wgpu::TextureFormat::Rgba8UnormSrgb,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING,
            wgpu::TextureUsages::TEXTURE_BINDING,
            "Ballistic Viewport",
        );
        let color_srgb = inner.color.clone();
        let color_unorm = inner.interface.clone();
        let depth = inner.depth.clone();
        let size = inner.size;
        Self {
            inner,
            color_srgb,
            color_unorm,
            depth,
            size,
        }
    }

    pub fn readback_rgba(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Vec<u8>> {
        self.inner
            .readback(device, queue)
            .context("GPU readback failed")
    }
}

pub struct MeshViewport {
    wgpu_state: Option<egui_wgpu::RenderState>,
    target: Option<OffscreenTarget>,
    texture_id: Option<egui::TextureId>,
    scene: Option<BallisticMeshScene>,
    m2_scene: Option<M2ViewportScene>,
    m2_water_pipelines: Option<mandrake_render::water::SharedWaterPipelines>,
    cached_helper: Option<(PathBuf, Option<TagArchive>)>,
    active_key: Option<(TagKey, u64)>,
    m2_active_key: Option<(FourCC, u64)>,
    pub camera: EditorCamera,
    pub options: ViewportDisplayOptions,
    last_frame: Option<Instant>,
    last_gpu_render: Option<Instant>,
    last_water_tick: Option<Instant>,
    elapsed_sec: f32,
    smoothed_fps: f32,
    last_error: Option<String>,
    viewport_dirty: bool,
    last_rendered_camera: Option<CameraRenderKey>,
    last_rendered_options: Option<ViewportDisplayOptions>,
    last_overlay_signature: Option<OverlaySignature>,
    last_canvas_rect: Option<Rect>,
    render_count: u64,
    overlay_upload_count: u64,
}

impl Drop for MeshViewport {
    fn drop(&mut self) {
        if let (Some(state), Some(id)) = (self.wgpu_state.as_ref(), self.texture_id.take()) {
            state.renderer.write().free_texture(&id);
        }
    }
}

impl MeshViewport {
    pub fn new(wgpu_state: Option<egui_wgpu::RenderState>) -> Self {
        Self {
            wgpu_state,
            target: None,
            texture_id: None,
            scene: None,
            m2_scene: None,
            m2_water_pipelines: None,
            cached_helper: None,
            active_key: None,
            m2_active_key: None,
            camera: EditorCamera {
                target: [0.0; 3],
                distance: 28.0,
                yaw: 0.0,
                pitch: EditorCamera::DEFAULT_PITCH,
                fov_y: mandrake_view::camera::Camera::DEFAULT_FOV_Y,
                near: 0.5,
                far: 600.0,
            },
            options: ViewportDisplayOptions::default(),
            last_frame: None,
            last_gpu_render: None,
            last_water_tick: None,
            elapsed_sec: 0.0,
            smoothed_fps: 0.0,
            last_error: None,
            viewport_dirty: true,
            last_rendered_camera: None,
            last_rendered_options: None,
            last_overlay_signature: None,
            last_canvas_rect: None,
            render_count: 0,
            overlay_upload_count: 0,
        }
    }

    pub fn has_gpu(&self) -> bool {
        self.wgpu_state.is_some()
    }

    pub fn poll_wgpu_device(&self) {
        if let Some(state) = self.wgpu_state.as_ref() {
            let _ = state.device.poll(wgpu::PollType::Poll);
        }
    }

    pub fn last_canvas_rect(&self) -> Option<Rect> {
        self.last_canvas_rect
    }

    pub fn render_count(&self) -> u64 {
        self.render_count
    }

    pub fn overlay_upload_count(&self) -> u64 {
        self.overlay_upload_count
    }

    pub fn is_dirty(&self) -> bool {
        self.viewport_dirty
    }

    pub fn mark_dirty(&mut self) {
        self.viewport_dirty = true;
    }

    pub fn stats(&self) -> Option<SceneStats> {
        self.scene.as_ref().map(BallisticMeshScene::stats)
    }

    pub fn scene(&self) -> Option<&BallisticMeshScene> {
        self.scene.as_ref()
    }

    pub fn scene_mut(&mut self) -> Option<&mut BallisticMeshScene> {
        self.viewport_dirty = true;
        self.scene.as_mut()
    }

    pub fn m2_scene(&self) -> Option<&M2ViewportScene> {
        self.m2_scene.as_ref()
    }

    pub fn m2_scene_mut(&mut self) -> Option<&mut M2ViewportScene> {
        self.viewport_dirty = true;
        self.m2_scene.as_mut()
    }

    pub fn m2_stats(&self) -> Option<M2SceneStats> {
        self.m2_scene.as_ref().map(M2ViewportScene::stats)
    }

    pub fn invalidate(&mut self) {
        self.scene = None;
        self.m2_scene = None;
        self.active_key = None;
        self.m2_active_key = None;
        self.last_error = None;
        self.viewport_dirty = true;
        self.last_rendered_camera = None;
        self.last_rendered_options = None;
        self.last_overlay_signature = None;
        self.last_water_tick = None;
    }

    pub fn focus_world_point(&mut self, world_pos: [f32; 3], distance: Option<f32>) {
        self.camera.target = world_pos;
        if let Some(d) = distance {
            self.camera.distance = d.clamp(EditorCamera::MIN_DISTANCE, EditorCamera::MAX_DISTANCE);
        }
        self.viewport_dirty = true;
    }

    fn ensure_ballistic_helper(&mut self, game_dir: Option<&Path>) {
        let Some(dir) = game_dir else {
            return;
        };
        let reload = self
            .cached_helper
            .as_ref()
            .is_none_or(|(cached_dir, _)| cached_dir != dir);
        if reload {
            let loaded = load_ballistic_helper_archive(dir);
            self.cached_helper = Some((dir.to_path_buf(), loaded));
        }
    }

    pub fn sync_editable_mesh_live(&mut self, scope: MeshSyncScope, editable: &M3EditableMesh) {
        if !scope.terrain && !scope.water && !scope.markers {
            return;
        }
        let (Some(state), Some(scene)) = (self.wgpu_state.as_ref(), self.scene.as_mut()) else {
            return;
        };
        if scope.terrain || scope.water {
            scene.sync_terrain_and_water(&state.device, &state.queue, editable, scope.water);
        }
        if scope.markers {
            let _ = scene.update_marker_transforms(editable);
        }
        self.last_overlay_signature = None;
        self.viewport_dirty = true;
    }

    pub fn sync_editable_mesh(
        &mut self,
        scope: MeshSyncScope,
        editable: &M3EditableMesh,
        archive_fn: impl FnOnce() -> Result<TagArchive>,
        game_dir: Option<&Path>,
    ) {
        if !scope.terrain && !scope.water && !scope.markers {
            return;
        }
        if self.wgpu_state.is_none() || self.scene.is_none() {
            return;
        }
        if (scope.terrain || scope.water)
            && let (Some(state), Some(scene)) = (self.wgpu_state.as_ref(), self.scene.as_mut())
        {
            scene.sync_terrain_and_water(&state.device, &state.queue, editable, scope.water);
        }
        if scope.markers {
            let updated_in_place = self
                .scene
                .as_mut()
                .is_some_and(|scene| scene.update_marker_transforms(editable));
            if !updated_in_place && let Ok(archive) = archive_fn() {
                self.ensure_ballistic_helper(game_dir);
                let helper = self
                    .cached_helper
                    .as_ref()
                    .and_then(|(_, arch)| arch.as_ref());
                if let (Some(state), Some(scene)) = (self.wgpu_state.as_ref(), self.scene.as_mut())
                {
                    scene.sync_markers(&state.device, &state.queue, &archive, helper, editable);
                }
            }
        }
        self.last_overlay_signature = None;
        self.viewport_dirty = true;
    }

    pub fn sync_live_tag_edit(
        &mut self,
        key: TagKey,
        bytes: &[u8],
        archive_fn: impl FnOnce() -> Result<TagArchive>,
        game_dir: Option<&Path>,
    ) -> bool {
        if self.wgpu_state.is_none() || self.scene.is_none() {
            return false;
        }
        let synced = match &key.group.0 {
            b"glli" => {
                if let (Some(state), Some(scene)) = (self.wgpu_state.as_ref(), self.scene.as_mut())
                    && scene.mesh().header.global_lighting_tag == Some(key.id)
                    && let Ok(glli) = mandrake_tag::m3::GlliTag::from_bytes(bytes)
                {
                    scene.sync_glli(&state.device, &state.queue, &glli);
                    true
                } else {
                    false
                }
            }
            b"grsp" => {
                let matches_mesh = self
                    .scene
                    .as_ref()
                    .is_some_and(|s| s.mesh().header.ground_sprites_tag == Some(key.id));
                if matches_mesh
                    && let Ok(archive) = archive_fn()
                    && let (Some(state), Some(scene)) =
                        (self.wgpu_state.as_ref(), self.scene.as_mut())
                {
                    scene.sync_grsp(&state.device, &state.queue, &archive);
                    true
                } else {
                    false
                }
            }
            b"loli" => {
                if let Ok(archive) = archive_fn() {
                    self.ensure_ballistic_helper(game_dir);
                    let helper = self
                        .cached_helper
                        .as_ref()
                        .and_then(|(_, arch)| arch.as_ref());
                    if let (Some(state), Some(scene)) =
                        (self.wgpu_state.as_ref(), self.scene.as_mut())
                    {
                        scene.sync_local_lights(&state.device, &state.queue, &archive, helper);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            b"txst" => {
                if let (Some(state), Some(scene)) = (self.wgpu_state.as_ref(), self.scene.as_mut())
                    && scene.mesh().header.terrain_txst == Some(key.id)
                    && let Ok(txst) = TxstTag::from_bytes(bytes)
                {
                    scene.sync_terrain_txst(&state.device, &state.queue, &txst)
                } else {
                    false
                }
            }
            b"unit" | b"mons" | b"scen" | b"proj" | b"lpgr" => {
                if let Ok(archive) = archive_fn() {
                    self.ensure_ballistic_helper(game_dir);
                    let helper = self
                        .cached_helper
                        .as_ref()
                        .and_then(|(_, arch)| arch.as_ref());
                    if let (Some(state), Some(scene)) =
                        (self.wgpu_state.as_ref(), self.scene.as_mut())
                    {
                        scene.refresh_markers(&state.device, &state.queue, &archive, helper);
                        self.last_overlay_signature = None;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            _ => false,
        };
        if synced {
            self.viewport_dirty = true;
        }
        synced
    }

    pub fn write_landscape_region(&mut self, rect: PixelRect, rgba: &[u8]) -> bool {
        if let (Some(state), Some(scene)) = (self.wgpu_state.as_ref(), self.scene.as_ref())
            && scene.write_landscape_region(&state.queue, rect, rgba)
        {
            self.viewport_dirty = true;
            return true;
        }
        false
    }

    pub fn replace_landscape_rgba(&mut self, width: u32, height: u32, rgba: &[u8]) {
        if let (Some(state), Some(scene)) = (self.wgpu_state.as_ref(), self.scene.as_mut()) {
            scene.replace_landscape_rgba(&state.device, &state.queue, width, height, rgba);
            self.viewport_dirty = true;
        }
    }

    pub fn set_custom_lightmap(&mut self, width: u32, height: u32, rgba: &[u8]) {
        if let (Some(state), Some(scene)) = (self.wgpu_state.as_ref(), self.scene.as_mut()) {
            scene.set_custom_lightmap(&state.device, &state.queue, width, height, rgba);
            self.viewport_dirty = true;
        }
    }

    pub fn restore_glli_lightmap(&mut self) {
        if let (Some(state), Some(scene)) = (self.wgpu_state.as_ref(), self.scene.as_mut()) {
            scene.restore_glli_lightmap(&state.device, &state.queue);
            self.viewport_dirty = true;
        }
    }

    pub fn sync_m2_unit_sprites(
        &mut self,
        enabled: bool,
        m2_ctx: Option<&mut Myth2TargetContext>,
        m3_archive: Option<&TagArchive>,
        native_m2_units: bool,
    ) {
        if let (Some(state), Some(scene)) = (self.wgpu_state.as_ref(), self.scene.as_mut()) {
            scene.sync_m2_unit_sprites(
                &state.device,
                &state.queue,
                enabled,
                m2_ctx,
                m3_archive,
                native_m2_units,
            );
            self.viewport_dirty = true;
        }
    }

    pub fn update_editor_overlays(
        &mut self,
        brush: Option<&BrushCursorOverlay>,
        selected_cells: &HashSet<usize>,
        selected_markers: &HashSet<usize>,
        grid_kind: GridOverlayKind,
        axis_mode: AxisMode,
    ) {
        let (Some(state), Some(scene)) = (self.wgpu_state.as_ref(), self.scene.as_mut()) else {
            return;
        };
        let signature = OverlaySignature {
            brush: brush.map(BrushCursorKey::from_overlay),
            selected_cells: hash_index_set(selected_cells),
            selected_markers: hash_index_set(selected_markers),
            grid_kind,
            axis_mode,
        };
        if self.last_overlay_signature == Some(signature) {
            return;
        }
        scene.update_editor_overlays(
            &state.device,
            &state.queue,
            brush,
            selected_cells,
            selected_markers,
            grid_kind,
            axis_mode,
        );
        self.last_overlay_signature = Some(signature);
        self.overlay_upload_count += 1;
        self.viewport_dirty = true;
    }

    pub fn mark_active_revision(&mut self, key: TagKey, revision: u64) {
        if self.active_key.map(|(k, _)| k) == Some(key) {
            self.active_key = Some((key, revision));
        }
    }

    pub fn reset_camera(&mut self) {
        if let Some(scene) = self.scene.as_ref() {
            self.camera.reset_for_mesh(&scene.mesh().mesh);
            self.viewport_dirty = true;
        } else if let Some(scene) = self.m2_scene.as_ref() {
            self.camera.reset_for_mesh(scene.mesh());
            self.viewport_dirty = true;
        }
    }

    pub fn needs_load(&self, key: TagKey, revision: u64) -> bool {
        self.active_key != Some((key, revision))
    }

    pub fn ensure_mesh_loaded(
        &mut self,
        key: TagKey,
        revision: u64,
        archive_fn: impl FnOnce() -> Result<TagArchive>,
        mesh_bytes: &[u8],
        game_dir: Option<&Path>,
    ) {
        if self.active_key == Some((key, revision)) && self.scene.is_some() {
            return;
        }
        if self.wgpu_state.is_none() {
            self.active_key = Some((key, revision));
            self.last_error = Some("3D viewport unavailable (no wgpu render context)".to_owned());
            return;
        }

        let mesh = match M3MeshTag::from_bytes(mesh_bytes) {
            Ok(m) => m,
            Err(e) => {
                self.scene = None;
                self.active_key = Some((key, revision));
                self.last_error = Some(format!("Failed to parse mesh {key}: {e}"));
                return;
            }
        };
        let archive = match archive_fn() {
            Ok(a) => a,
            Err(e) => {
                self.scene = None;
                self.active_key = Some((key, revision));
                self.last_error = Some(format!("Failed to build effective tag archive: {e}"));
                return;
            }
        };

        self.ensure_ballistic_helper(game_dir);
        let state = self.wgpu_state.as_ref().expect("wgpu state checked");
        let ballistic_helper = self
            .cached_helper
            .as_ref()
            .and_then(|(_, arch)| arch.as_ref());
        let reset_cam = self.active_key.map(|(k, _)| k) != Some(key);
        let scene = BallisticMeshScene::build(
            &state.device,
            &state.queue,
            &archive,
            mesh,
            key.id,
            ballistic_helper,
        );
        if reset_cam {
            self.camera = EditorCamera::for_mesh(&scene.mesh().mesh);
        }
        self.scene = Some(scene);
        self.m2_scene = None;
        self.active_key = Some((key, revision));
        self.m2_active_key = None;
        self.last_error = None;
        self.last_overlay_signature = None;
        self.last_rendered_camera = None;
        self.last_rendered_options = None;
        self.last_water_tick = None;
        self.viewport_dirty = true;
    }

    pub fn ensure_m2_mesh_loaded(
        &mut self,
        catalog: Option<&M2Catalog>,
        project: &M2PluginProject,
        mesh_id: FourCC,
        revision: u64,
        preset: &M2PresetState,
    ) {
        if self.m2_active_key == Some((mesh_id, revision)) && self.m2_scene.is_some() {
            self.sync_m2_preset(preset);
            return;
        }
        let Some(state) = self.wgpu_state.as_ref() else {
            self.m2_active_key = Some((mesh_id, revision));
            self.last_error = Some("3D viewport unavailable (no wgpu render context)".to_owned());
            return;
        };
        let reset_cam = self.m2_active_key.map(|(k, _)| k) != Some(mesh_id);
        let shared_water = self
            .m2_water_pipelines
            .get_or_insert_with(|| mandrake_render::water::SharedWaterPipelines::new(&state.device))
            .clone();
        match M2ViewportScene::build_with_water_pipelines(
            &state.device,
            &state.queue,
            catalog,
            project,
            mesh_id,
            preset,
            Some(shared_water),
        ) {
            Ok(scene) => {
                if reset_cam {
                    self.camera = EditorCamera::for_mesh(scene.mesh());
                }
                self.scene = None;
                self.active_key = None;
                self.m2_scene = Some(scene);
                self.m2_active_key = Some((mesh_id, revision));
                self.last_error = None;
                self.last_overlay_signature = None;
                self.last_rendered_camera = None;
                self.last_rendered_options = None;
                self.last_water_tick = None;
                self.viewport_dirty = true;
            }
            Err(err) => {
                self.scene = None;
                self.m2_scene = None;
                self.active_key = None;
                self.m2_active_key = Some((mesh_id, revision));
                self.last_error = Some(format!("Failed to load Myth II map {mesh_id}: {err}"));
            }
        }
    }

    pub fn sync_m2_preset(&mut self, preset: &M2PresetState) {
        let (Some(state), Some(scene)) = (self.wgpu_state.as_ref(), self.m2_scene.as_mut()) else {
            return;
        };
        if scene.preset() != preset {
            scene.sync_preset(&state.device, &state.queue, preset);
            self.viewport_dirty = true;
        }
    }

    pub fn update_m2_selection_overlay(
        &mut self,
        selected_markers: &HashSet<usize>,
        axis_mode: AxisMode,
    ) {
        if let (Some(state), Some(scene)) = (self.wgpu_state.as_ref(), self.m2_scene.as_mut()) {
            scene.update_selection_overlay(
                &state.device,
                &state.queue,
                selected_markers,
                axis_mode,
            );
            self.viewport_dirty = true;
        }
    }

    fn ensure_target(&mut self, width: u32, height: u32) -> Option<egui::TextureId> {
        let state = self.wgpu_state.as_ref()?;
        let width = width.clamp(64, 4096);
        let height = height.clamp(64, 4096);
        let needs_resize = self
            .target
            .as_ref()
            .is_none_or(|t| t.size != (width, height));
        if needs_resize {
            let target = OffscreenTarget::new(&state.device, width, height);
            let mut renderer = state.renderer.write();
            // egui's fragment shader expects gamma-encoded bytes sampled through an unorm view.
            if let Some(id) = self.texture_id {
                renderer.update_egui_texture_from_wgpu_texture(
                    &state.device,
                    &target.color_unorm,
                    wgpu::FilterMode::Linear,
                    id,
                );
            } else {
                let id = renderer.register_native_texture(
                    &state.device,
                    &target.color_unorm,
                    wgpu::FilterMode::Linear,
                );
                self.texture_id = Some(id);
            }
            self.target = Some(target);
            self.viewport_dirty = true;
        }
        self.texture_id
    }

    pub fn render_toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.toggle_value(&mut self.options.show_colormap, "Colormap");
            ui.toggle_value(&mut self.options.show_terrain_type, "Terrain Type");
            ui.toggle_value(&mut self.options.show_render_grid, "Render Grid");
            ui.toggle_value(&mut self.options.show_physics_grid, "Physics Grid");
            ui.toggle_value(&mut self.options.show_media_grid, "Media Grid");
            ui.separator();
            ui.toggle_value(&mut self.options.show_water, "Water");
            ui.add_enabled(
                self.options.show_water,
                egui::Button::selectable(self.options.animate_water, "Animate Water"),
            )
            .clicked()
            .then(|| {
                self.options.animate_water = !self.options.animate_water;
            });
            ui.toggle_value(&mut self.options.show_ground_sprites, "Ground Sprites");
            ui.separator();

            ui.label(RichText::new("Markers:").small());
            egui::ComboBox::from_id_salt("ballistic_marker_display_mode")
                .selected_text(self.options.marker_mode.label())
                .width(128.0)
                .show_ui(ui, |ui| {
                    for mode in MarkerDisplayMode::ALL {
                        ui.selectable_value(&mut self.options.marker_mode, mode, mode.label());
                    }
                });

            ui.separator();
            if ui.button("Reset Camera").clicked() {
                self.reset_camera();
            }
        });
    }

    pub fn render_terrain_type_legend(ui: &mut egui::Ui) {
        let palette = BallisticPalette::for_ui(ui);
        egui::Frame::new()
            .fill(palette.legend_bg)
            .stroke(Stroke::new(1.0, palette.legend_border))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(egui::Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Terrain Types:").small().strong());
                    for info in TERRAIN_TYPES {
                        let c = Color32::from_rgb(
                            (info.color[0] * 255.0).round() as u8,
                            (info.color[1] * 255.0).round() as u8,
                            (info.color[2] * 255.0).round() as u8,
                        );
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                            ui.painter().rect_filled(rect, 2.0, c);
                            ui.painter().rect_stroke(
                                rect,
                                2.0,
                                Stroke::new(1.0, palette.panel_border),
                                egui::StrokeKind::Inside,
                            );
                            ui.label(
                                RichText::new(format!("{}:{}", info.index, info.name))
                                    .small()
                                    .color(palette.secondary_text),
                            );
                        });
                    }
                });
            });
    }

    pub fn render_canvas(&mut self, ui: &mut egui::Ui, allow_keyboard: bool) {
        let _ = self.render_canvas_interactive(ui, allow_keyboard, None, None);
    }

    pub fn render_canvas_interactive(
        &mut self,
        ui: &mut egui::Ui,
        allow_keyboard: bool,
        marquee: Option<(Pos2, Pos2, Color32)>,
        hover_info: Option<&str>,
    ) -> Option<(Rect, egui::Response)> {
        let ctx = ui.ctx().clone();
        let palette = BallisticPalette::for_ui(ui);

        let avail = ui.available_size();
        let desired = Vec2::new(avail.x.max(64.0), (avail.y - 26.0).max(64.0));

        if let Some(err) = &self.last_error {
            let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
            self.last_canvas_rect = Some(rect);
            ui.painter().rect_filled(rect, 4.0, palette.error_banner_bg);
            ui.painter().rect_stroke(
                rect,
                4.0,
                Stroke::new(1.0, palette.error_banner_border),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                err,
                egui::FontId::proportional(14.0),
                palette.error_banner_text,
            );
            return None;
        }

        let now = Instant::now();
        let dt = self
            .last_frame
            .map_or(1.0 / 60.0, |prev| {
                now.saturating_duration_since(prev).as_secs_f32()
            })
            .clamp(0.001, 0.1);
        self.last_frame = Some(now);

        let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
        self.last_canvas_rect = Some(rect);

        let keyboard_active = allow_keyboard && !ctx.egui_wants_keyboard_input();
        let mut keyboard_cam_moved = false;
        let mut cam_moved = false;
        let active_mesh_ref = self
            .scene
            .as_ref()
            .map(|s| (&s.mesh().mesh, s.half_extents()))
            .or_else(|| self.m2_scene.as_ref().map(|s| (s.mesh(), s.half_extents())));
        if let Some((mesh_ref, half_extents)) = active_mesh_ref {
            let ground_h = |wx: f32, wz: f32| {
                mesh_ref.terrain_height_at(half_extents.0 - wx, wz + half_extents.1)
            };

            if keyboard_active {
                let input = ctx.input(|i| {
                    let forward = f32::from(i.key_down(Key::W)) - f32::from(i.key_down(Key::S));
                    let right = f32::from(i.key_down(Key::D)) - f32::from(i.key_down(Key::A));
                    let orbit_yaw = f32::from(i.key_down(Key::E)) - f32::from(i.key_down(Key::Q));
                    let zoom = f32::from(i.key_down(Key::V)) - f32::from(i.key_down(Key::C));
                    let pitch = f32::from(i.key_down(Key::R)) - f32::from(i.key_down(Key::F));
                    CameraMoveInput {
                        forward,
                        right,
                        orbit_yaw,
                        zoom,
                        pitch,
                        fast: i.modifiers.shift,
                    }
                });
                if self
                    .camera
                    .apply_keyboard(&input, dt, half_extents, ground_h)
                {
                    keyboard_cam_moved = true;
                    cam_moved = true;
                }
            }

            let alt_held = ctx.input(|i| i.modifiers.alt);
            let drag = response.drag_delta();
            if drag.length_sq() > 0.0 {
                if response.dragged_by(egui::PointerButton::Secondary)
                    || (alt_held && response.dragged_by(egui::PointerButton::Primary))
                {
                    self.camera.orbit(-drag.x * 0.0065, drag.y * 0.0055);
                    cam_moved = true;
                } else if response.dragged_by(egui::PointerButton::Middle) {
                    self.camera.pan_screen(
                        [drag.x, drag.y],
                        [rect.width(), rect.height()],
                        half_extents,
                        ground_h,
                    );
                    cam_moved = true;
                }
            }

            if response.hovered() {
                let scroll_y = ctx.input(|i| i.smooth_scroll_delta.y);
                if scroll_y.abs() > 0.01 {
                    self.camera.zoom_wheel(scroll_y);
                    cam_moved = true;
                }
            }
        }

        let ppp = ctx.pixels_per_point();
        let px_w = (rect.width() * ppp).round().clamp(64.0, 4096.0) as u32;
        let px_h = (rect.height() * ppp).round().clamp(64.0, 4096.0) as u32;

        let cam_key = CameraRenderKey::from_camera(&self.camera);
        let camera_changed = cam_moved || self.last_rendered_camera != Some(cam_key);
        let options_changed = self.last_rendered_options != Some(self.options);
        let size_changed = self.target.as_ref().is_none_or(|t| t.size != (px_w, px_h));
        let pending_wave_flush = self
            .m2_scene
            .as_ref()
            .is_some_and(M2ViewportScene::has_pending_wave_repaint);
        if camera_changed || options_changed || size_changed || pending_wave_flush {
            self.viewport_dirty = true;
        }

        let has_animated_water = self.options.animate_water
            && (self
                .scene
                .as_ref()
                .is_some_and(|s| self.options.show_water && s.stats().has_water)
                || self.m2_scene.as_ref().is_some_and(|s| {
                    (self.options.show_water && s.preset().water_enabled && s.stats().has_water)
                        || (s.preset().fog_mode == M2PresetFogMode::HeightFog
                            && s.preset().fog_speed.abs() > 1e-4)
                }));
        let mut water_repaint_after: Option<Duration> = None;
        if has_animated_water {
            let due = match self.last_water_tick {
                None => true,
                Some(prev) => {
                    let elapsed = now.saturating_duration_since(prev);
                    if elapsed >= WATER_ANIMATION_INTERVAL {
                        true
                    } else {
                        water_repaint_after = Some(WATER_ANIMATION_INTERVAL - elapsed);
                        false
                    }
                }
            };
            if due {
                let step = self
                    .last_water_tick
                    .map_or(WATER_ANIMATION_INTERVAL.as_secs_f32(), |prev| {
                        now.saturating_duration_since(prev).as_secs_f32().min(0.25)
                    });
                self.elapsed_sec += step;
                self.last_water_tick = Some(now);
                self.viewport_dirty = true;
                water_repaint_after = Some(WATER_ANIMATION_INTERVAL);
            }
        } else {
            self.last_water_tick = None;
        }

        let mut throttle_repaint_after: Option<Duration> = None;
        let should_render_gpu = if !self.viewport_dirty {
            false
        } else if self.texture_id.is_none() {
            true
        } else if let Some(remaining) =
            remaining_gpu_render_delay(self.last_gpu_render, now, MAX_GPU_RENDER_INTERVAL)
        {
            throttle_repaint_after = Some(remaining);
            false
        } else {
            true
        };

        if should_render_gpu
            && (self.scene.is_some() || self.m2_scene.is_some())
            && self.wgpu_state.is_some()
        {
            let _ = self.ensure_target(px_w, px_h);
            if let (Some(state), Some(target)) = (self.wgpu_state.as_ref(), self.target.as_ref()) {
                let mut encoder =
                    state
                        .device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("Ballistic Viewport Encoder"),
                        });
                if let Some(scene) = self.scene.as_mut() {
                    scene.render_frame(
                        &state.device,
                        &state.queue,
                        &mut encoder,
                        &target.color_srgb,
                        &target.color_unorm,
                        &target.depth,
                        target.size,
                        &self.camera,
                        &self.options,
                        self.elapsed_sec,
                    );
                } else if let Some(scene) = self.m2_scene.as_mut() {
                    scene.render_frame(
                        &state.device,
                        &state.queue,
                        &mut encoder,
                        &target.color_srgb,
                        &target.color_unorm,
                        &target.depth,
                        target.size,
                        &self.camera,
                        &self.options,
                        self.elapsed_sec,
                    );
                }
                state.queue.submit(Some(encoder.finish()));
                let submitted_at = Instant::now();

                if let Some(prev) = self.last_gpu_render {
                    let render_dt = submitted_at
                        .saturating_duration_since(prev)
                        .as_secs_f32()
                        .max(0.001);
                    let inst_fps = (1.0 / render_dt).min(60.0);
                    self.smoothed_fps = if self.smoothed_fps <= 1.0 {
                        inst_fps
                    } else {
                        self.smoothed_fps * 0.85 + inst_fps * 0.15
                    };
                }
                self.last_gpu_render = Some(submitted_at);
                self.last_rendered_camera = Some(cam_key);
                self.last_rendered_options = Some(self.options);
                let still_flushing_waves = self
                    .m2_scene
                    .as_ref()
                    .is_some_and(M2ViewportScene::has_pending_wave_repaint);
                self.viewport_dirty = still_flushing_waves;
                if still_flushing_waves && water_repaint_after.is_none() {
                    water_repaint_after = Some(MAX_GPU_RENDER_INTERVAL);
                }
                self.render_count += 1;
            }
        }

        if let (Some(tex_id), true) = (
            self.texture_id,
            self.scene.is_some() || self.m2_scene.is_some(),
        ) {
            ui.painter().image(
                tex_id,
                rect,
                Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
            if self.options.marker_mode.shows_models()
                && let Some(scene) = self.scene.as_ref()
            {
                let labels = scene.m2_fallback_labels();
                if !labels.is_empty() {
                    let painter = ui.painter().with_clip_rect(rect);
                    let font = egui::FontId::monospace(10.5);
                    for (world_pos, text) in labels {
                        if let Some([sx, sy]) = project_world_to_viewport(
                            &self.camera,
                            *world_pos,
                            [rect.width(), rect.height()],
                        ) {
                            let screen_pos = Pos2::new(rect.min.x + sx, rect.min.y + sy);
                            if !rect.contains(screen_pos) {
                                continue;
                            }
                            let galley =
                                painter.layout_no_wrap(text.clone(), font.clone(), Color32::WHITE);
                            let pad = Vec2::new(4.0, 1.5);
                            let pill =
                                Rect::from_center_size(screen_pos, galley.size() + pad * 2.0);
                            painter.rect_filled(
                                pill,
                                CornerRadius::same(3),
                                Color32::from_rgba_unmultiplied(24, 34, 52, 215),
                            );
                            painter.rect_stroke(
                                pill,
                                CornerRadius::same(3),
                                Stroke::new(1.0, Color32::from_rgb(130, 180, 255)),
                                egui::StrokeKind::Inside,
                            );
                            painter.galley(pill.min + pad, galley, Color32::WHITE);
                        }
                    }
                }
            }
            if let Some((a, b, color)) = marquee {
                let mrect = Rect::from_two_pos(a, b).intersect(rect);
                if mrect.width() > 1.0 && mrect.height() > 1.0 {
                    let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 36);
                    ui.painter().rect_filled(mrect, 0.0, fill);
                    ui.painter().rect_stroke(
                        mrect,
                        0.0,
                        Stroke::new(1.5, color),
                        egui::StrokeKind::Inside,
                    );
                }
            }
            ui.painter().rect_stroke(
                rect,
                0.0,
                Stroke::new(1.0, palette.viewport_border),
                egui::StrokeKind::Inside,
            );

            let keyboard_repaint_after = keyboard_cam_moved.then_some(MAX_GPU_RENDER_INTERVAL);
            let next_repaint = [
                throttle_repaint_after,
                keyboard_repaint_after,
                water_repaint_after,
            ]
            .into_iter()
            .flatten()
            .min();
            if let Some(delay) = next_repaint {
                ctx.request_repaint_after(delay);
            }
        } else {
            ui.painter()
                .rect_filled(rect, 4.0, palette.viewport_placeholder_bg);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "3D Viewport Initializing...",
                egui::FontId::proportional(15.0),
                palette.viewport_placeholder_text,
            );
        }

        ui.add_space(2.0);
        self.render_hud_footer_with_info(ui, hover_info);
        Some((rect, response))
    }

    fn render_hud_footer_with_info(&self, ui: &mut egui::Ui, hover_info: Option<&str>) {
        let palette = BallisticPalette::for_ui(ui);
        let extra = hover_info.map(|s| format!("  |  {s}")).unwrap_or_default();
        let yaw_deg = self.camera.yaw.to_degrees().rem_euclid(360.0);
        let pitch_deg = self.camera.pitch.to_degrees();

        if let Some(scene) = self.scene.as_ref() {
            let stats = scene.stats();
            let (col, row) = world_to_cell_coords(&scene.mesh().mesh, self.camera.target);
            let helper_text = if stats.ballistic_helpers_loaded {
                "helpers: ballistic.tag"
            } else {
                "helpers: wireframe gizmos"
            };

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{:.0} FPS  |  Cam ({col:.1}, {row:.1}, y={:.2})  yaw={yaw_deg:.0}°  pitch={pitch_deg:.0}°  dist={:.1}{extra}",
                        self.smoothed_fps, self.camera.target[1], self.camera.distance
                    ))
                    .monospace()
                    .small()
                    .color(palette.secondary_text),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}x{} cells  |  {} markers ({}U/{}S/{}O)  |  {} lights  |  {helper_text}",
                            stats.cell_width,
                            stats.cell_height,
                            stats.total_markers,
                            stats.unit_markers,
                            stats.scenery_markers,
                            stats.other_markers,
                            stats.local_lights
                        ))
                        .small()
                        .color(palette.muted_text),
                    );
                });
            });
            return;
        }

        if let Some(scene) = self.m2_scene.as_ref() {
            let stats = scene.stats();
            let (col, row) = world_to_cell_coords(scene.mesh(), self.camera.target);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{:.0} FPS  |  Cam ({col:.1}, {row:.1}, y={:.2})  yaw={yaw_deg:.0}°  pitch={pitch_deg:.0}°  dist={:.1}{extra}",
                        self.smoothed_fps, self.camera.target[1], self.camera.distance
                    ))
                    .monospace()
                    .small()
                    .color(palette.secondary_text),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}x{} cells  |  {} markers ({}U/{}S/{}M/{}O)  |  {} models  |  {} lights",
                            stats.cell_width,
                            stats.cell_height,
                            stats.total_markers,
                            stats.unit_markers,
                            stats.scenery_markers,
                            stats.model_markers,
                            stats.other_markers,
                            stats.loaded_models,
                            stats.local_lights
                        ))
                        .small()
                        .color(palette.muted_text),
                    );
                });
            });
        }
    }
}

#[cfg(test)]
pub fn headless_render_state() -> Result<egui_wgpu::RenderState> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .or_else(|_| {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: true,
            ..Default::default()
        }))
    })
    .map_err(|e| anyhow::anyhow!("No wgpu adapter available: {e}"))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("Ballistic Headless Test Device"),
        ..Default::default()
    }))
    .map_err(|e| anyhow::anyhow!("Failed to create wgpu device: {e}"))?;
    let target_format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let renderer = egui_wgpu::Renderer::new(
        &device,
        target_format,
        egui_wgpu::RendererOptions::default(),
    );
    Ok(egui_wgpu::RenderState {
        adapter,
        available_adapters: Vec::new(),
        instance,
        device,
        queue,
        target_format,
        renderer: std::sync::Arc::new(egui::mutex::RwLock::new(renderer)),
    })
}

#[cfg(test)]
pub fn headless_device_queue() -> Result<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .or_else(|_| {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: true,
            ..Default::default()
        }))
    })
    .map_err(|e| anyhow::anyhow!("No wgpu adapter available: {e}"))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("Ballistic Headless Test Device"),
        ..Default::default()
    }))
    .map_err(|e| anyhow::anyhow!("Failed to create wgpu device: {e}"))?;
    Ok((device, queue))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mandrake_common::FourCC;
    use mandrake_tag::archive_writer::MonolithTag;
    use mandrake_tag::header::SBTagHeader;
    use mandrake_tag::m3::{M3EditableMesh, build_m3_plugin};

    fn render_scene_to_rgba(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &mut BallisticMeshScene,
        camera: &EditorCamera,
        options: &ViewportDisplayOptions,
        size: (u32, u32),
    ) -> Vec<u8> {
        let target = OffscreenTarget::new(device, size.0, size.1);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Ballistic Test Render Encoder"),
        });
        scene.render_frame(
            device,
            queue,
            &mut encoder,
            &target.color_srgb,
            &target.color_unorm,
            &target.depth,
            size,
            camera,
            options,
            0.5,
        );
        queue.submit(Some(encoder.finish()));
        target
            .readback_rgba(device, queue)
            .expect("readback rendered frame")
    }

    fn count_unique_rgb(rgba: &[u8]) -> usize {
        let mut seen = std::collections::HashSet::new();
        for px in rgba.as_chunks::<4>().0 {
            seen.insert((px[0], px[1], px[2]));
        }
        seen.len()
    }

    #[test]
    fn synthetic_flat_mesh_offscreen_render_produces_varied_pixels_with_overlays() {
        let Ok((device, queue)) = headless_device_queue() else {
            return;
        };
        let mut editable = M3EditableMesh::new_flat(1, 1).expect("flat 1x1 mesh");
        for r in 0..32usize {
            for c in 0..32usize {
                let idx = r * 32 + c;
                let hill =
                    (((c as f32 - 16.0).powi(2) + (r as f32 - 16.0).powi(2)).sqrt() * 0.25).cos();
                editable.mesh.cells[idx].physical_height = (hill * 600.0) as i16;
                editable.mesh.cells[idx].flags = ((6 + ((c + r) % 4)) as u16) << 4 | 7;
            }
        }
        let mesh_bytes = editable.to_bytes().expect("serialize flat mesh");
        let mesh_id = FourCC(*b"flat");
        let header = SBTagHeader {
            identifier: 0,
            flags: 0,
            tag_type_idx: 0,
            name: [0; 32],
            tag_type: FourCC(*b"mesh"),
            tag_id: mesh_id,
            tag_data_offset: 0,
            tag_data_size: mesh_bytes.len() as i32,
            user_data: 0,
            version: 11,
            destination: 0,
            owner_index: 0,
            signature: SBTagHeader::SIGNATURE,
        };
        let plugin_bytes = build_m3_plugin(
            "Synthetic Test",
            "",
            &[MonolithTag {
                header,
                data: mesh_bytes.clone(),
            }],
            &[],
        )
        .expect("build plugin");
        let archive = TagArchive::from_bytes(plugin_bytes).expect("archive");
        let parsed = M3MeshTag::from_bytes(&mesh_bytes).expect("parse mesh");

        let mut scene = BallisticMeshScene::build(&device, &queue, &archive, parsed, mesh_id, None);
        let camera = EditorCamera::for_mesh(&scene.mesh().mesh);
        let options = ViewportDisplayOptions {
            show_colormap: false,
            show_terrain_type: true,
            show_render_grid: true,
            show_physics_grid: true,
            marker_mode: MarkerDisplayMode::BoundingBoxes,
            ..Default::default()
        };
        let rgba = render_scene_to_rgba(&device, &queue, &mut scene, &camera, &options, (320, 240));
        assert_eq!(rgba.len(), 320 * 240 * 4);
        let unique = count_unique_rgb(&rgba);
        assert!(
            unique > 20,
            "synthetic offscreen render should produce varied shaded+overlay pixels, got {unique} unique colors"
        );
    }

    #[test]
    fn gpu_render_cadence_caps_at_60_fps() {
        let t0 = Instant::now();
        assert_eq!(
            remaining_gpu_render_delay(None, t0, MAX_GPU_RENDER_INTERVAL),
            None
        );

        let t_early = t0 + Duration::from_millis(5);
        let rem = remaining_gpu_render_delay(Some(t0), t_early, MAX_GPU_RENDER_INTERVAL)
            .expect("must throttle when less than 16.67 ms elapsed");
        assert!(rem > Duration::from_millis(10) && rem <= MAX_GPU_RENDER_INTERVAL);

        let t_ready = t0 + Duration::from_millis(17);
        assert_eq!(
            remaining_gpu_render_delay(Some(t0), t_ready, MAX_GPU_RENDER_INTERVAL),
            None
        );
    }

    #[test]
    fn offscreen_target_exposes_unorm_view_for_egui_registration() {
        let Ok(state) = headless_render_state() else {
            return;
        };
        let mut viewport = MeshViewport::new(Some(state));
        let id1 = viewport
            .ensure_target(320, 240)
            .expect("register initial offscreen target");
        let target = viewport.target.as_ref().expect("target created");
        assert_eq!(target.size, (320, 240));
        assert!(viewport.is_dirty());

        let id2 = viewport
            .ensure_target(400, 300)
            .expect("resize offscreen target");
        assert_eq!(
            id1, id2,
            "resizing should update the existing egui TextureId"
        );
        assert_eq!(viewport.target.as_ref().expect("target").size, (400, 300));
    }
}
