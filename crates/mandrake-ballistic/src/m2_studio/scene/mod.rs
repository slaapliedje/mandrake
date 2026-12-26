mod assets;
mod render;

use std::collections::HashSet;

use anyhow::{Context, Result};
use mandrake_common::FourCC;
use mandrake_m3_render::M3LocalBounds;
use mandrake_render::{
    BillboardRenderer, GtaoPass, LandscapeTexture, ModelMesh, ModelRenderer, PointLight,
    RenderPipelineConfig, SunShadowMap, TerrainMesh, TerrainRenderer, TextureAtlas,
    TranslucentBatch, create_atlas_from_images_with_offsets,
};
use mandrake_tag::mesh::{MarkerEntry, MarkerPaletteEntry, MeshTag};
use mandrake_tag::model_hit::model_world_matrix;
use mandrake_view::billboard::{BillboardInstance, SpritePassOrder, SpritePassScratch};
use mandrake_view::landscape::LandscapeTexels;
use mandrake_view::media::MediaSurface;
use mandrake_view::rotation::port_model_matrix;
use mandrake_view::water::light_from_angles;

use crate::camera::EditorCamera;
use crate::catalog::TagKey;
use crate::m2_studio::catalog::{M2Catalog, M2PluginProject};
use crate::m2_studio::preset::M2PresetState;
use crate::mesh_edit::AxisMode;
use crate::overlays::{
    MarkerDisplayMode, MarkerOverlayInput, OverlayGpuRenderer, OverlayMeshBuffer,
    build_selected_markers_overlay,
};
use crate::picking::pick_marker_ray;

use assets::{
    build_markers_and_assets, build_water_shading, load_landscape, resolve_bytes,
    resolve_media_surface,
};

pub(super) const FLAMING_PROJECTILE_FLAG: u32 = 0x1_0000;
pub(super) const WORLD_UNITS_PER_CELL: f32 = 512.0;
pub(super) const MARKER_FLAG_INVISIBLE: u32 = 0x0001;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct M2SceneStats {
    pub cell_width: u16,
    pub cell_height: u16,
    pub total_markers: usize,
    pub model_markers: usize,
    pub unit_markers: usize,
    pub scenery_markers: usize,
    pub other_markers: usize,
    pub loaded_models: usize,
    pub unit_sprites: usize,
    pub scenery_sprites: usize,
    pub local_lights: usize,
    pub has_water: bool,
    pub has_colormap: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct M2PickedMarker {
    pub marker_index: usize,
    pub marker_type: i16,
    pub marker_id: i16,
    pub world_pos: [f32; 3],
    pub palette_tag: Option<FourCC>,
}

pub(super) struct PlacedM2Marker {
    pub(super) marker_index: usize,
    pub(super) marker_id: i16,
    pub(super) marker_type: i16,
    pub(super) difficulty_flags: i16,
    pub(super) invisible: bool,
    pub(super) world_pos: [f32; 3],
    pub(super) model_matrix: [[f32; 4]; 4],
    pub(super) palette_tag: Option<FourCC>,
    pub(super) local_bounds: Option<M3LocalBounds>,
    pub(super) model_idx: Option<usize>,
    pub(super) has_sprite: bool,
}

pub(super) struct PlacedModelDraw {
    pub(super) model_mesh_idx: usize,
    pub(super) _uniform_buf: wgpu::Buffer,
    pub(super) bind_group: wgpu::BindGroup,
    pub(super) bound_sphere: ([f32; 3], f32),
    pub(super) invisible: bool,
}

pub(super) struct SpriteBillboards {
    pub(super) atlas: TextureAtlas,
    pub(super) base_instances: Vec<BillboardInstance>,
    pub(super) sorted_instances: Vec<BillboardInstance>,
    pub(super) sort_scratch: SpritePassScratch,
    pub(super) sort_order: SpritePassOrder,
    pub(super) last_sort_view: Option<([f32; 3], [f32; 3])>,
    pub(super) instance_buffer: Option<wgpu::Buffer>,
}

pub struct M2ViewportScene {
    pub(super) mesh: MeshTag,
    pub(super) ground_low: f32,
    pub(super) ground_high: f32,
    pub(super) terrain_renderer: TerrainRenderer,
    pub(super) model_renderer: ModelRenderer,
    pub(super) billboard_renderer: BillboardRenderer,
    pub(super) overlay_renderer: OverlayGpuRenderer,
    pub(super) sun_shadow_map: SunShadowMap,
    pub(super) gtao: GtaoPass,
    pub(super) terrain_mesh: TerrainMesh,
    pub(super) media_surface: Option<MediaSurface>,
    pub(super) water_pipelines: mandrake_render::water::SharedWaterPipelines,
    pub(super) water: Option<mandrake_render::water::WaterShading>,
    pub(super) landscape_texels: Option<LandscapeTexels>,
    pub(super) landscape_rgba: Option<Vec<u8>>,
    pub(super) landscape_tex: Option<LandscapeTexture>,
    pub(super) untextured_tex: LandscapeTexture,
    pub(super) model_meshes: Vec<ModelMesh>,
    pub(super) placed_models: Vec<PlacedModelDraw>,
    pub(super) empty_translucent: TranslucentBatch,
    pub(super) sprites: Option<SpriteBillboards>,
    pub(super) empty_billboard_atlas: TextureAtlas,
    pub(super) empty_billboard_buf: wgpu::Buffer,
    pub(super) placed_markers: Vec<PlacedM2Marker>,
    pub(super) sample_lights: Vec<(PointLight, bool)>,
    pub(super) preset: M2PresetState,
    pub(super) clear_color: wgpu::Color,
    pub(super) render_grid_buf: OverlayMeshBuffer,
    pub(super) physics_grid_buf: OverlayMeshBuffer,
    pub(super) media_grid_buf: OverlayMeshBuffer,
    pub(super) terrain_type_buf: OverlayMeshBuffer,
    pub(super) marker_overlay_buf: OverlayMeshBuffer,
    pub(super) selected_overlay_buf: OverlayMeshBuffer,
    pub(super) render_grid_dirty: bool,
    pub(super) physics_grid_dirty: bool,
    pub(super) media_grid_dirty: bool,
    pub(super) terrain_type_dirty: bool,
    pub(super) cached_marker_mode: Option<MarkerDisplayMode>,
    pub(super) stats: M2SceneStats,
    pub(super) last_water_tick: i32,
    pub(super) water_waves_pending: u8,
}

impl M2ViewportScene {
    pub fn build(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        catalog: Option<&M2Catalog>,
        project: &M2PluginProject,
        mesh_id: FourCC,
        preset: &M2PresetState,
    ) -> Result<Self> {
        Self::build_with_water_pipelines(device, queue, catalog, project, mesh_id, preset, None)
    }

    pub fn build_with_water_pipelines(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        catalog: Option<&M2Catalog>,
        project: &M2PluginProject,
        mesh_id: FourCC,
        preset: &M2PresetState,
        water_pipelines: Option<mandrake_render::water::SharedWaterPipelines>,
    ) -> Result<Self> {
        let mesh_key = TagKey::new(FourCC(*b"mesh"), mesh_id);
        let raw_mesh = resolve_bytes(catalog, project, mesh_key)
            .with_context(|| format!("Myth II mesh '{mesh_id}' not found"))?;
        let mut mesh = MeshTag::from_bytes(&raw_mesh)
            .map_err(|e| anyhow::anyhow!("Failed to parse Myth II mesh '{mesh_id}': {e}"))?;
        mesh.mesh_id = mesh_id;

        let scene_config = RenderPipelineConfig {
            width: 512,
            height: 512,
            target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };
        let overlay_config = RenderPipelineConfig {
            target_format: wgpu::TextureFormat::Rgba8Unorm,
            ..scene_config.clone()
        };

        let mut terrain_renderer = TerrainRenderer::new(device, queue, &scene_config);
        let sun_shadow_map = SunShadowMap::new(device);
        terrain_renderer.attach_sun_shadow_map(device, &sun_shadow_map);

        let model_renderer = ModelRenderer::with_reflection_format(
            device,
            queue,
            &scene_config,
            wgpu::TextureFormat::Rgba8Unorm,
        );
        let billboard_renderer = BillboardRenderer::new(device, queue, &overlay_config);
        let overlay_renderer = OverlayGpuRenderer::new(
            device,
            &terrain_renderer.uniform_bind_group_layout,
            wgpu::TextureFormat::Rgba8Unorm,
            Some(wgpu::TextureFormat::Depth32Float),
        );
        let gtao = GtaoPass::new(device, wgpu::TextureFormat::Rgba8UnormSrgb);

        let media_surface = resolve_media_surface(catalog, project, &mesh);
        let terrain_mesh = TerrainMesh::from_mesh_tag(device, &mesh, 1.0, media_surface, None);

        let (landscape_texels, landscape_rgba, landscape_tex) =
            load_landscape(catalog, project, &mesh, device, queue, &terrain_renderer);
        let untextured_tex =
            terrain_renderer.create_landscape_texture(device, queue, 1, 1, &[214, 214, 218, 255]);

        let water_pipelines = water_pipelines
            .unwrap_or_else(|| mandrake_render::water::SharedWaterPipelines::new(device));
        let water = if preset.water_enabled
            && terrain_mesh.num_media_indices > 0
            && let Some(surface) = media_surface
        {
            Some(build_water_shading(
                device,
                queue,
                &terrain_renderer,
                &billboard_renderer,
                &mesh,
                &terrain_mesh,
                surface,
                landscape_texels.as_ref(),
                landscape_rgba.as_deref(),
                preset,
                &water_pipelines,
            ))
        } else {
            None
        };
        let water_waves_pending = u8::from(water.is_some());

        let (model_meshes, placed_models, sprites, placed_markers, sample_lights, counts) =
            build_markers_and_assets(
                device,
                queue,
                catalog,
                project,
                &mesh,
                &model_renderer,
                &billboard_renderer,
            );

        let empty_atlas_img = image::RgbaImage::from_raw(1, 1, vec![0, 0, 0, 0]).expect("1x1");
        let empty_billboard_atlas = create_atlas_from_images_with_offsets(
            device,
            queue,
            &billboard_renderer.texture_bind_group_layout,
            &[empty_atlas_img],
            &[(0, 0)],
        );
        let empty_billboard_buf = BillboardRenderer::create_instance_buffer(device, &[]);

        let (ground_low, ground_high) = ground_range(&mesh);
        let has_water_surface = terrain_mesh.num_media_indices > 0 && media_surface.is_some();

        let stats = M2SceneStats {
            cell_width: mesh.cell_width,
            cell_height: mesh.cell_height,
            total_markers: placed_markers.len(),
            model_markers: counts.model_markers,
            unit_markers: counts.unit_markers,
            scenery_markers: counts.scenery_markers,
            other_markers: counts.other_markers,
            loaded_models: model_meshes.len(),
            unit_sprites: counts.unit_sprites,
            scenery_sprites: counts.scenery_sprites,
            local_lights: sample_lights.len(),
            has_water: has_water_surface,
            has_colormap: landscape_tex.is_some(),
        };

        let clear_color = wgpu::Color {
            r: 0.08,
            g: 0.09,
            b: 0.11,
            a: 1.0,
        };

        Ok(Self {
            mesh,
            ground_low,
            ground_high,
            terrain_renderer,
            model_renderer,
            billboard_renderer,
            overlay_renderer,
            sun_shadow_map,
            gtao,
            terrain_mesh,
            media_surface,
            water_pipelines,
            water,
            landscape_texels,
            landscape_rgba,
            landscape_tex,
            untextured_tex,
            model_meshes,
            placed_models,
            empty_translucent: TranslucentBatch::new(device),
            sprites,
            empty_billboard_atlas,
            empty_billboard_buf,
            placed_markers,
            sample_lights,
            preset: preset.clone(),
            clear_color,
            render_grid_buf: OverlayMeshBuffer::new(device, "M2 Render Grid"),
            physics_grid_buf: OverlayMeshBuffer::new(device, "M2 Physics Grid"),
            media_grid_buf: OverlayMeshBuffer::new(device, "M2 Media Grid"),
            terrain_type_buf: OverlayMeshBuffer::new(device, "M2 Terrain Types"),
            marker_overlay_buf: OverlayMeshBuffer::new(device, "M2 Marker Gizmos"),
            selected_overlay_buf: OverlayMeshBuffer::new(device, "M2 Selected Marker Gizmo"),
            render_grid_dirty: true,
            physics_grid_dirty: true,
            media_grid_dirty: true,
            terrain_type_dirty: true,
            cached_marker_mode: None,
            stats,
            last_water_tick: -1,
            water_waves_pending,
        })
    }

    pub fn mesh(&self) -> &MeshTag {
        &self.mesh
    }

    pub fn stats(&self) -> M2SceneStats {
        self.stats
    }

    pub fn half_extents(&self) -> (f32, f32) {
        (
            f32::from(self.mesh.cell_width) * 0.5,
            f32::from(self.mesh.cell_height) * 0.5,
        )
    }

    pub fn preset(&self) -> &M2PresetState {
        &self.preset
    }

    pub fn has_pending_wave_repaint(&self) -> bool {
        self.preset.water_enabled && self.water.is_some() && self.water_waves_pending > 0
    }

    pub fn sync_preset(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        next: &M2PresetState,
    ) {
        self.preset = next.clone();
        let can_water = self.terrain_mesh.num_media_indices > 0 && self.media_surface.is_some();
        if !next.water_enabled || !can_water {
            self.water = None;
            self.water_waves_pending = 0;
        } else {
            let needs_rebuild = match self.water.as_ref() {
                None => true,
                Some(w) => w.requires_rebuild_for(&next.water, 1.0),
            };
            if needs_rebuild {
                self.water = Some(build_water_shading(
                    device,
                    queue,
                    &self.terrain_renderer,
                    &self.billboard_renderer,
                    &self.mesh,
                    &self.terrain_mesh,
                    self.media_surface.expect("checked"),
                    self.landscape_texels.as_ref(),
                    self.landscape_rgba.as_deref(),
                    next,
                    &self.water_pipelines,
                ));
                self.last_water_tick = -1;
            } else if let Some(water) = self.water.as_mut() {
                let mut water_settings = next.water;
                if water_settings.light_direction.is_none()
                    && next.sun_enabled
                    && (next.sun_intensity > 0.0 || next.sun_shadow_strength > 0.0)
                {
                    water_settings.light_direction =
                        Some(light_from_angles(next.sun_elevation, next.sun_azimuth));
                    water_settings.sun_aligned_light = true;
                }
                let _ = water.update_settings(queue, &self.mesh, 1.0, &water_settings);
            }
            self.water_waves_pending = 1;
        }
    }

    pub fn sprite_draw_positions(&self) -> Vec<[f32; 3]> {
        let Some(sprites) = &self.sprites else {
            return Vec::new();
        };
        if sprites.last_sort_view.is_some() {
            let start = sprites.sort_order.sorted.start as usize;
            let end = (sprites.sort_order.sorted.end as usize).min(sprites.sorted_instances.len());
            sprites.sorted_instances[start..end]
                .iter()
                .map(|inst| inst.position)
                .collect()
        } else {
            sprites
                .base_instances
                .iter()
                .map(|inst| inst.position)
                .collect()
        }
    }

    pub fn update_selection_overlay(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        selected_markers: &HashSet<usize>,
        axis_mode: AxisMode,
    ) {
        if selected_markers.is_empty() {
            self.selected_overlay_buf.upload(device, queue, &[]);
            return;
        }
        let inputs = self.marker_overlay_inputs(MarkerDisplayMode::BoundingBoxes);
        let lines = build_selected_markers_overlay(&inputs, selected_markers, axis_mode);
        self.selected_overlay_buf.upload(device, queue, &lines);
    }

    pub fn pick_marker(
        &self,
        editor_camera: &EditorCamera,
        cursor_px: [f32; 2],
        viewport_px: [f32; 2],
    ) -> Option<M2PickedMarker> {
        let w = viewport_px[0].round().max(1.0) as u32;
        let h = viewport_px[1].round().max(1.0) as u32;
        let (origin, dir) = editor_camera
            .to_camera()
            .screen_ray(cursor_px[0], cursor_px[1], w, h);
        let inputs = self.marker_overlay_inputs(MarkerDisplayMode::BoundingBoxes);
        let idx = pick_marker_ray(&inputs, origin, dir)?;
        let pm = self.placed_markers.get(idx)?;
        Some(M2PickedMarker {
            marker_index: pm.marker_index,
            marker_type: pm.marker_type,
            marker_id: pm.marker_id,
            world_pos: pm.world_pos,
            palette_tag: pm.palette_tag,
        })
    }

    pub fn marker_world_pos(&self, marker_index: usize) -> Option<[f32; 3]> {
        self.placed_markers.get(marker_index).map(|m| m.world_pos)
    }

    pub(super) fn marker_overlay_inputs(&self, mode: MarkerDisplayMode) -> Vec<MarkerOverlayInput> {
        self.placed_markers
            .iter()
            .map(|m| {
                let has_model = match mode {
                    MarkerDisplayMode::SimpleModels | MarkerDisplayMode::ComplexModels => {
                        m.model_idx.is_some() || m.has_sprite
                    }
                    _ => false,
                };
                MarkerOverlayInput {
                    marker_type: m.marker_type,
                    difficulty_flags: m.difficulty_flags,
                    invisible: m.invisible,
                    world_pos: m.world_pos,
                    model_matrix: m.model_matrix,
                    local_bounds: m.local_bounds,
                    has_model,
                }
            })
            .collect()
    }
}

pub(super) fn m2_marker_world_pos(mesh: &MeshTag, marker: &MarkerEntry) -> [f32; 3] {
    let (wx, wy, wz) = mesh.marker_world_position(marker, 1.0);
    if matches!(
        marker.marker_type,
        MarkerPaletteEntry::TYPE_MODEL | MarkerPaletteEntry::TYPE_MODEL_ANIM
    ) {
        [wx, marker.z as f32 / WORLD_UNITS_PER_CELL, wz]
    } else {
        [wx, wy, wz]
    }
}

pub(super) fn marker_model_matrix(marker: &MarkerEntry, world_pos: [f32; 3]) -> [[f32; 4]; 4] {
    let m = model_world_matrix(marker.yaw as u16, marker.pitch as u16);
    port_model_matrix(&m, world_pos)
}

fn ground_range(mesh: &MeshTag) -> (f32, f32) {
    let mut heights: Vec<f32> = mesh
        .cells
        .iter()
        .map(|c| {
            let h = if c.flags & 0x1800 != 0 {
                c.media_height
            } else {
                c.physical_height
            };
            f32::from(h) / WORLD_UNITS_PER_CELL
        })
        .collect();
    heights.sort_by(f32::total_cmp);
    let low = heights.first().copied().unwrap_or(0.0);
    let high = heights
        .get(heights.len() * 95 / 100)
        .copied()
        .unwrap_or(low);
    (low, high)
}
