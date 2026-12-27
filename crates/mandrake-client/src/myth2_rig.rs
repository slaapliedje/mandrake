use crate::app::frame_budget::{FrameClock, GpuTimer};
use crate::corpse;
use crate::map_load::build_terrain_mesh;
use crate::media;
use crate::model_instances::{
    ModelInstance, ModelMeshKey, animating_shadow_overlays, attach_model_media,
    changed_animating_shadow_rects, follow_sim_model_animations,
    load_model_instances_with_hd_sprites, tick_model_animations,
};
use crate::object_bounds;
use crate::particles::ParticleField;
use crate::projectile_local::LocalProjectiles;
use crate::render_passes::{PassRule, WorldPasses, WorldTargets};
use crate::scenery;
use crate::scenery_billboards::{
    ObjectShadow, ReflectionRipple, SceneryPart, SceneryView, StaticSceneryCache,
    apply_reflection_ripples, baked_shadow_scale_for_sun, generate_connector_billboards,
    generate_scenery_billboards_with_fire, generate_scenery_billboards_with_options,
    scale_darken_overlay,
};
use crate::sprite_manager::ClientSpriteManager;
use crate::ui_scale::{Sampling, UiFilter};
use crate::unit_anim::UnitAnimator;
use crate::world_assembly::{
    FrameScenery, LocalOverlays, Myth2FrameCaches, Myth2Gpu, Myth2Lighting, Myth2View, Myth2World,
    StaticSceneryIndex,
};
use mandrake_common::LocalRandom;
use mandrake_render::{
    BillboardRenderer, LandscapeTexture, ModelMesh, ModelRenderer, RenderPipelineConfig,
    TerrainMesh, TerrainRenderer, TranslucentBatch,
};
use mandrake_sim::Simulation;
use mandrake_sprites::landscape_edit::{apply_landscape_edit, apply_stain};
use mandrake_tag::collection::TerrainTexture;
use mandrake_tag::{InterfaceColorTable, MeshConnectorList, MeshTag, TagArchive};
use mandrake_view::billboard::BillboardInstance;
use mandrake_view::camera::Camera;
use mandrake_view::landscape::{
    LandscapeTexels, OverlayDiffScratch, OverlayGrid, PixelRect, ShadeOverlay,
    changed_overlay_rects_into,
};
use mandrake_view::selection;
use mandrake_view::view_region::{RegionView, ViewRegion};
use std::collections::BTreeMap;
use std::sync::Arc;
use tracing::info;

const CELL_SIZE: f32 = 1.0;

pub(crate) struct Myth2WorldPipelines {
    terrain: TerrainRenderer,
    models: ModelRenderer,
    billboards: BillboardRenderer,
    reflection_edge: std::sync::OnceLock<mandrake_render::ReflectionEdge>,
    point_shadow: Arc<std::sync::OnceLock<mandrake_render::PointShadowPipelines>>,
    water: std::sync::OnceLock<mandrake_render::water::SharedWaterPipelines>,
}

impl Myth2WorldPipelines {
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        config: &RenderPipelineConfig,
        interface_format: wgpu::TextureFormat,
    ) -> Self {
        Self {
            terrain: TerrainRenderer::new(device, queue, config),
            models: ModelRenderer::with_reflection_format(device, queue, config, interface_format),
            billboards: BillboardRenderer::with_interface_format(
                device,
                queue,
                config,
                interface_format,
            ),
            reflection_edge: std::sync::OnceLock::new(),
            point_shadow: Arc::new(std::sync::OnceLock::new()),
            water: std::sync::OnceLock::new(),
        }
    }
}

// D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT is 512 bytes; keeping every copy
// offset 512-byte aligned avoids DX12's intermediate copy-buffer fallback
// and its upstream wgpu-hal allocation leak.
const TEXTURE_COPY_OFFSET_ALIGNMENT: usize = 512;

#[derive(Default)]
pub(crate) struct LandscapeUpload {
    bytes: Vec<u8>,
    copies: Vec<(PixelRect, u64)>,
}

impl LandscapeUpload {
    pub(crate) fn clear(&mut self) {
        self.bytes.clear();
        self.copies.clear();
    }

    fn padded_row(rect: PixelRect) -> usize {
        (rect.width as usize * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize)
    }

    #[cfg(test)]
    pub(crate) fn add(&mut self, rect: PixelRect, rgba: &[u8]) {
        let row = rect.width as usize * 4;
        self.add_with(rect, |dst, padded| {
            for (y, line) in rgba.chunks_exact(row).enumerate() {
                let start = y * padded;
                dst[start..start + row].copy_from_slice(line);
            }
        });
    }

    pub(crate) fn add_with(&mut self, rect: PixelRect, fill: impl FnOnce(&mut [u8], usize)) {
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        let padded = Self::padded_row(rect);
        let offset = self
            .bytes
            .len()
            .next_multiple_of(TEXTURE_COPY_OFFSET_ALIGNMENT);
        let end = offset + rect.height as usize * padded;
        self.bytes.resize(end, 0);
        self.copies.push((rect, offset as u64));
        fill(&mut self.bytes[offset..end], padded);
    }

    #[cfg(test)]
    pub(crate) fn apply_to_rgba(&self, dst: &mut [u8], tex_w: u32) {
        let tex_stride = tex_w as usize * 4;
        for &(rect, offset) in &self.copies {
            let row = rect.width as usize * 4;
            let padded = Self::padded_row(rect);
            let base = offset as usize;
            for y in 0..rect.height as usize {
                let src = &self.bytes[base + y * padded..base + y * padded + row];
                let dst_off = (rect.y as usize + y) * tex_stride + rect.x as usize * 4;
                dst[dst_off..dst_off + row].copy_from_slice(src);
            }
        }
    }

    pub(crate) fn encode_into(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        texture: &mut LandscapeTexture,
    ) {
        if self.copies.is_empty() {
            return;
        }
        let (gpu_tex, staging) = texture.texture_and_staging_mut();
        if !staging.upload(device, queue, &self.bytes) {
            return;
        }
        let Some(buffer) = staging.buffer() else {
            return;
        };
        Self::encode_copies(&self.copies, encoder, buffer, gpu_tex);
    }

    fn encode_copies(
        copies: &[(PixelRect, u64)],
        encoder: &mut wgpu::CommandEncoder,
        buffer: &wgpu::Buffer,
        texture: &wgpu::Texture,
    ) {
        let tex_w = texture.width();
        let tex_h = texture.height();
        for &(rect, offset) in copies {
            if rect.width == 0
                || rect.height == 0
                || rect.x.checked_add(rect.width).is_none_or(|x1| x1 > tex_w)
                || rect.y.checked_add(rect.height).is_none_or(|y1| y1 > tex_h)
            {
                continue;
            }
            let to = wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: rect.x,
                    y: rect.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            };
            let size = wgpu::Extent3d {
                width: rect.width,
                height: rect.height,
                depth_or_array_layers: 1,
            };
            encoder.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: Some(Self::padded_row(rect) as u32),
                        rows_per_image: None,
                    },
                },
                to,
                size,
            );
        }
    }
}

pub(crate) struct SingleFrameBuild {
    pub(crate) ticks: u32,
    pub(crate) ticks_without_engine: u32,
    pub(crate) mesh_ripple: crate::mesh_ripple::MeshRipple,
    pub(crate) projfx_log: Option<crate::projfx_log::ProjfxLog>,
}

pub(crate) enum RigBuildMode {
    Incremental,
    SingleFrame(Box<SingleFrameBuild>),
}

pub(crate) struct RigBuildSpec<'a> {
    pub(crate) output_size: (u32, u32),
    pub(crate) scene_format: wgpu::TextureFormat,
    pub(crate) interface_format: wgpu::TextureFormat,
    pub(crate) resolution_scale: f32,
    pub(crate) reflection_soft_edge: bool,
    pub(crate) fire_enhanced: bool,
    pub(crate) ao_config: mandrake_render::GtaoConfig,
    pub(crate) sun_shadow_strength: Option<f32>,
    pub(crate) water: Option<&'a mandrake_view::water::WaterSettings>,
    pub(crate) terrain_texture: Option<&'a TerrainTexture>,
    pub(crate) water_color_texture: Option<&'a TerrainTexture>,
    pub(crate) landscape_detail: Option<&'a mandrake_render::detail::LandscapeDetail>,
    pub(crate) detail_textures: bool,
    pub(crate) detail_packs: &'a [Arc<TagArchive>],
    pub(crate) hd_sprites: bool,
    pub(crate) hd_sprite_packs: &'a [Arc<TagArchive>],
    pub(crate) async_streaming: bool,
    pub(crate) stream_budget_mb: f32,
    pub(crate) archive: &'a TagArchive,
    pub(crate) large_archive: Option<&'a TagArchive>,
    pub(crate) mesh_tag: &'a MeshTag,
    pub(crate) connectors: &'a MeshConnectorList,
    pub(crate) interface_collection: Option<&'a mandrake_tag::CollectionTag>,
    pub(crate) interface_colors: Option<InterfaceColorTable>,
    pub(crate) scenery_objects: scenery::SceneryObjects,
    pub(crate) sim: &'a Simulation,
    pub(crate) camera_eye: [f32; 3],
    pub(crate) mode: RigBuildMode,
    pub(crate) progress: Option<&'a crate::startup::LoadProgress>,
    pub(crate) m3_map: Option<&'a crate::m3_in_m2_adapter::LoadedM3InM2>,
}

pub(crate) enum RigLandscapeMode<'a> {
    Incremental {
        edits: &'a [corpse::LandscapeEdit],
    },
    Whole {
        texture: Option<&'a TerrainTexture>,
        water_color_texture: Option<&'a TerrainTexture>,
        water_settings: Option<&'a mandrake_view::water::WaterSettings>,
        edits: &'a [corpse::LandscapeEdit],
    },
}

pub(crate) struct RigFrame<'a> {
    pub(crate) mesh_tag: &'a MeshTag,
    pub(crate) sim: &'a Simulation,
    pub(crate) world: &'a crate::world_view::WorldView,
    pub(crate) camera: &'a Camera,
    pub(crate) scene_size: (u32, u32),
    pub(crate) bars: (i32, i32),
    pub(crate) animator: &'a UnitAnimator,
    pub(crate) interface: &'a crate::interface_state::InterfaceView,
    pub(crate) local_time: i32,
    pub(crate) band: Option<selection::PixelRect>,
    pub(crate) gesture: Option<&'a crate::overlays::MoveGesture>,
    pub(crate) markers: &'a crate::move_marker::LocalSprites,
    pub(crate) particles: Option<&'a ParticleField>,
    pub(crate) local_projectiles: Option<&'a LocalProjectiles>,
    pub(crate) local_overlays: LocalOverlays,
    pub(crate) sampling: Sampling,
    pub(crate) sprite_filter: Option<UiFilter>,
    pub(crate) fog: (&'a crate::fog::MapFog, f32),
    pub(crate) lighting: crate::lighting::MapLighting,
    pub(crate) fire_time: f32,
    pub(crate) fire_paused: bool,
    pub(crate) fire_state: Option<&'a mut crate::fire_fx::FireFxState>,
    pub(crate) scenery: (Vec<BillboardInstance>, Vec<ObjectShadow>),
    pub(crate) lightning_random: &'a mut LocalRandom,
    pub(crate) landscape: RigLandscapeMode<'a>,
    pub(crate) m3_lightmap: Option<&'a mandrake_m3_in_m2_render::M3TerrainLightmap>,
}

pub(crate) struct RigTargets<'a> {
    pub(crate) fallback: WorldTargets<'a>,
    pub(crate) dst_color: &'a wgpu::TextureView,
}

pub(crate) struct RigFrameOutput {
    pub(crate) region_view: Option<RegionView>,
    pub(crate) view_region: Option<ViewRegion>,
    pub(crate) billboard_count: usize,
}

pub(crate) struct Myth2RenderRig {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) terrain_renderer: TerrainRenderer,
    pub(crate) terrain_mesh: TerrainMesh,
    pub(crate) mesh_ripple: crate::mesh_ripple::MeshRipple,
    pub(crate) media_time: Option<i32>,
    pub(crate) landscape: Option<(LandscapeTexels, LandscapeTexture)>,
    pub(crate) static_shadows: Vec<ObjectShadow>,
    pub(crate) static_lights: Vec<mandrake_render::PointLight>,
    pub(crate) moving_shadows: Vec<ObjectShadow>,
    pub(crate) baked_shadow_scale_256: u16,
    pub(crate) landscape_edits_applied: usize,
    pub(crate) stain_random: LocalRandom,
    pub(crate) scene_scale: Option<mandrake_render::SceneScaleTarget>,
    pub(crate) reflection_edge: Option<mandrake_render::ReflectionEdge>,
    pub(crate) m3_gpu: Option<mandrake_m3_in_m2_render::M3InM2Gpu>,
    pub(crate) point_shadow_atlas: mandrake_render::PointLightShadowAtlas,
    pub(crate) sun_shadow_map: mandrake_render::SunShadowMap,
    pub(crate) water: Option<mandrake_render::water::WaterShading>,
    pub(crate) water_enabled: bool,
    pub(crate) fire: Option<mandrake_render::fire::FireShading>,
    pub(crate) gtao: Option<mandrake_render::GtaoPass>,
    pub(crate) ao_config: mandrake_render::GtaoConfig,
    render_config: RenderPipelineConfig,
    pub(crate) ripple_sources: crate::water_ripples_input::RippleSources,
    pub(crate) ripple_clock: Option<u128>,
    pub(crate) model_renderer: ModelRenderer,
    pub(crate) model_meshes: BTreeMap<ModelMeshKey, ModelMesh>,
    pub(crate) model_instances: Vec<ModelInstance>,
    pub(crate) model_effect_meshes: crate::model_effects::EffectMeshCache,
    pub(crate) translucent_batch: TranslucentBatch,
    pub(crate) category2_batch: TranslucentBatch,
    pub(crate) reflection_batch: mandrake_render::ReflectionBatch,
    pub(crate) billboard_renderer: BillboardRenderer,
    pub(crate) sprite_mgr: ClientSpriteManager,
    pub(crate) team_cache_tick: Option<u32>,
    pub(crate) scenery_billboards: Vec<BillboardInstance>,
    pub(crate) billboard_scratch: Vec<BillboardInstance>,
    pub(crate) scenery_ripples: Vec<ReflectionRipple>,
    pub(crate) scenery_ripples_time: Option<i32>,
    pub(crate) scenery_animator: scenery::SceneryAnimator,
    pub(crate) scenery_shadow_rects: Vec<PixelRect>,
    pub(crate) landscape_upload: LandscapeUpload,
    static_shadow_grid: StaticShadowGridCache,
    overlay_diff_scratch: OverlayDiffScratch,
    deferred_tiles: DeferredLandscapeTiles,
    static_scenery_index: StaticSceneryIndex,
    static_scenery_gen: u64,
    static_ripples_gen: u64,
    pub(crate) static_scenery_cache: StaticSceneryCache,
    dynamic_scenery_cache: DynamicSceneryCache,
    frame_caches: Myth2FrameCaches,
    pub(crate) streamer: crate::asset_stream::AssetStreamer,
    pending_detail: Option<PendingLandscapeDetail>,
    scenery_hd_dirty: bool,
}

struct PendingLandscapeDetail {
    batch_id: u64,
    detail: Arc<mandrake_render::detail::LandscapeDetail>,
    textures: mandrake_render::detail::DetailTextures,
    remaining_layers: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DynamicSceneryShadowKey {
    objects_gen: u64,
    anim_gen: u64,
    history_shape: bool,
    media_ptr: usize,
    media_revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DynamicSceneryBillboardKey {
    shadow: DynamicSceneryShadowKey,
    camera_ground: (i32, i32),
    local_time: i32,
    fire_enhanced: bool,
}

#[derive(Default)]
struct DynamicSceneryCache {
    shadow_key: Option<DynamicSceneryShadowKey>,
    shadows: Vec<ObjectShadow>,
    billboard_key: Option<DynamicSceneryBillboardKey>,
    billboards: Vec<BillboardInstance>,
    staged: bool,
}

const DEFERRED_TILE_SHIFT: u32 = 6;
const DEFERRED_TILE_SIZE: u32 = 1 << DEFERRED_TILE_SHIFT;
const FRUSTUM_PAD_XY: f32 = 2.0;
const FRUSTUM_PAD_Y: f32 = 4.0;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct DeferredTileRect {
    x0: u8,
    y0: u8,
    x1: u8,
    y1: u8,
}

impl DeferredTileRect {
    const EMPTY: Self = Self {
        x0: 0,
        y0: 0,
        x1: 0,
        y1: 0,
    };

    fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    fn from_clipped(tx: u32, ty: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> Self {
        let ox = tx * DEFERRED_TILE_SIZE;
        let oy = ty * DEFERRED_TILE_SIZE;
        Self {
            x0: (x0 - ox) as u8,
            y0: (y0 - oy) as u8,
            x1: (x1 - ox) as u8,
            y1: (y1 - oy) as u8,
        }
    }

    fn contains(self, other: Self) -> bool {
        !self.is_empty()
            && self.x0 <= other.x0
            && self.y0 <= other.y0
            && self.x1 >= other.x1
            && self.y1 >= other.y1
    }

    fn union(&mut self, other: Self) -> bool {
        if self.is_empty() {
            *self = other;
            true
        } else {
            self.x0 = self.x0.min(other.x0);
            self.y0 = self.y0.min(other.y0);
            self.x1 = self.x1.max(other.x1);
            self.y1 = self.y1.max(other.y1);
            false
        }
    }

    fn into_pixel_rect(self, tx: u32, ty: u32) -> PixelRect {
        let ox = tx * DEFERRED_TILE_SIZE;
        let oy = ty * DEFERRED_TILE_SIZE;
        PixelRect {
            x: ox + u32::from(self.x0),
            y: oy + u32::from(self.y0),
            width: u32::from(self.x1 - self.x0),
            height: u32::from(self.y1 - self.y0),
        }
    }
}

#[derive(Default)]
pub(crate) struct DeferredLandscapeTiles {
    tex_w: u32,
    tex_h: u32,
    tiles_x: u32,
    tiles_y: u32,
    aabbs: Vec<[f32; 6]>,
    deferred: Vec<DeferredTileRect>,
    visible: Vec<bool>,
    deferred_count: usize,
    scratch_dirty: Vec<PixelRect>,
}

impl DeferredLandscapeTiles {
    pub(crate) fn from_grid(
        cell_w: u32,
        cell_h: u32,
        cell_size: f32,
        tex_w: u32,
        tex_h: u32,
        cell_y_bounds: impl Fn(u32, u32) -> Option<(f32, f32)>,
    ) -> Self {
        let tiles_x = tex_w.div_ceil(DEFERRED_TILE_SIZE);
        let tiles_y = tex_h.div_ceil(DEFERRED_TILE_SIZE);
        let count = (tiles_x * tiles_y) as usize;
        let half_w = cell_w as f32 * cell_size * 0.5;
        let half_d = cell_h as f32 * cell_size * 0.5;
        let pad_xy = FRUSTUM_PAD_XY * cell_size.max(1.0);
        let px_to_cell_x = if tex_w > 0 {
            cell_w as f32 / tex_w as f32
        } else {
            0.0
        };
        let px_to_cell_y = if tex_h > 0 {
            cell_h as f32 / tex_h as f32
        } else {
            0.0
        };
        let mut aabbs = Vec::with_capacity(count);
        for ty in 0..tiles_y {
            let py0 = ty * DEFERRED_TILE_SIZE;
            let py1 = (py0 + DEFERRED_TILE_SIZE).min(tex_h);
            let r0 = ((py0 as f32 * px_to_cell_y).floor() as u32).saturating_sub(2);
            let r1 = ((py1 as f32 * px_to_cell_y).ceil() as u32 + 2).min(cell_h);
            let z0 = py0 as f32 * px_to_cell_y * cell_size - half_d - pad_xy;
            let z1 = py1 as f32 * px_to_cell_y * cell_size - half_d + pad_xy;
            for tx in 0..tiles_x {
                let px0 = tx * DEFERRED_TILE_SIZE;
                let px1 = (px0 + DEFERRED_TILE_SIZE).min(tex_w);
                let c0 = ((px0 as f32 * px_to_cell_x).floor() as u32).saturating_sub(2);
                let c1 = ((px1 as f32 * px_to_cell_x).ceil() as u32 + 2).min(cell_w);
                // Terrain render space mirrors X (`x = half_w - col * cell_size`) while Z grows with row.
                let x0 = half_w - px1 as f32 * px_to_cell_x * cell_size - pad_xy;
                let x1 = half_w - px0 as f32 * px_to_cell_x * cell_size + pad_xy;
                let mut min_y = f32::INFINITY;
                let mut max_y = f32::NEG_INFINITY;
                for r in r0..r1 {
                    for c in c0..c1 {
                        if let Some((lo, hi)) = cell_y_bounds(c, r) {
                            min_y = min_y.min(lo);
                            max_y = max_y.max(hi);
                        }
                    }
                }
                if !min_y.is_finite() || !max_y.is_finite() {
                    min_y = -64.0;
                    max_y = 64.0;
                }
                aabbs.push([x0, x1, min_y - FRUSTUM_PAD_Y, max_y + FRUSTUM_PAD_Y, z0, z1]);
            }
        }
        Self {
            tex_w,
            tex_h,
            tiles_x,
            tiles_y,
            aabbs,
            deferred: vec![DeferredTileRect::EMPTY; count],
            visible: vec![false; count],
            deferred_count: 0,
            scratch_dirty: Vec::new(),
        }
    }

    fn from_mesh(mesh_tag: &MeshTag, tex_w: u32, tex_h: u32) -> Self {
        let cell_w = u32::from(mesh_tag.cell_width);
        let cell_h = u32::from(mesh_tag.cell_height);
        Self::from_grid(cell_w, cell_h, CELL_SIZE, tex_w, tex_h, |c, r| {
            let cell = mesh_tag.cells.get((r * cell_w + c) as usize)?;
            let ph = f32::from(cell.physical_height) / 512.0;
            let mh = f32::from(cell.media_height) / 512.0;
            Some((ph.min(mh), ph.max(mh)))
        })
    }

    pub(crate) fn has_deferred(&self) -> bool {
        self.deferred_count > 0
    }

    #[cfg(test)]
    pub(crate) fn aabb_of(&self, tx: u32, ty: u32) -> [f32; 6] {
        self.aabbs[(ty * self.tiles_x + tx) as usize]
    }

    pub(crate) fn expand_cell_y(&mut self, col: u32, row: u32, cell_w: u32, cell_h: u32, y: f32) {
        if self.aabbs.is_empty() || cell_w == 0 || cell_h == 0 {
            return;
        }
        let px_per_cell_x = self.tex_w as f32 / cell_w as f32;
        let px_per_cell_y = self.tex_h as f32 / cell_h as f32;
        let px0 = ((col.saturating_sub(2) as f32 * px_per_cell_x).floor() as u32).min(self.tex_w);
        let px1 = ((((col + 3).min(cell_w) as f32) * px_per_cell_x).ceil() as u32).min(self.tex_w);
        let py0 = ((row.saturating_sub(2) as f32 * px_per_cell_y).floor() as u32).min(self.tex_h);
        let py1 = ((((row + 3).min(cell_h) as f32) * px_per_cell_y).ceil() as u32).min(self.tex_h);
        if px0 >= px1 || py0 >= py1 {
            return;
        }
        let tx0 = px0 >> DEFERRED_TILE_SHIFT;
        let tx1 = (px1 - 1) >> DEFERRED_TILE_SHIFT;
        let ty0 = py0 >> DEFERRED_TILE_SHIFT;
        let ty1 = (py1 - 1) >> DEFERRED_TILE_SHIFT;
        let lo = y - FRUSTUM_PAD_Y;
        let hi = y + FRUSTUM_PAD_Y;
        for ty in ty0..=ty1 {
            let row_base = (ty * self.tiles_x) as usize;
            for tx in tx0..=tx1 {
                let aabb = &mut self.aabbs[row_base + tx as usize];
                aabb[2] = aabb[2].min(lo);
                aabb[3] = aabb[3].max(hi);
            }
        }
    }

    fn frustum_planes(camera: &Camera, scene_size: (u32, u32)) -> Option<[[f32; 4]; 6]> {
        if scene_size.0 == 0 || scene_size.1 == 0 {
            return None;
        }
        let vp = camera.view_proj_matrix(scene_size.0 as f32 / scene_size.1 as f32);
        let m = vp.cols;
        let row = |r: usize| [m[0][r], m[1][r], m[2][r], m[3][r]];
        let r0 = row(0);
        let r1 = row(1);
        let r2 = row(2);
        let r3 = row(3);
        let add = |a: [f32; 4], b: [f32; 4]| [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]];
        let sub = |a: [f32; 4], b: [f32; 4]| [a[0] - b[0], a[1] - b[1], a[2] - b[2], a[3] - b[3]];
        let planes = [
            add(r3, r0),
            sub(r3, r0),
            add(r3, r1),
            sub(r3, r1),
            r2,
            sub(r3, r2),
        ];
        planes
            .iter()
            .all(|p| p.iter().all(|v| v.is_finite()))
            .then_some(planes)
    }

    fn aabb_visible(aabb: &[f32; 6], planes: &[[f32; 4]; 6]) -> bool {
        let [x0, x1, y0, y1, z0, z1] = *aabb;
        for &[a, b, c, d] in planes {
            let px = if a >= 0.0 { x1 } else { x0 };
            let py = if b >= 0.0 { y1 } else { y0 };
            let pz = if c >= 0.0 { z1 } else { z0 };
            if a * px + b * py + c * pz + d < 0.0 {
                return false;
            }
        }
        true
    }

    fn mark_deferred_local(&mut self, idx: usize, local: DeferredTileRect) {
        if self.deferred[idx].union(local) {
            self.deferred_count += 1;
        }
    }

    fn flush_tiles(&mut self, dirty: &mut Vec<PixelRect>, only_visible: bool) {
        if self.deferred_count == 0 {
            return;
        }
        let tiles_x = self.tiles_x;
        for ty in 0..self.tiles_y {
            let row_base = (ty * tiles_x) as usize;
            let mut run: Option<PixelRect> = None;
            for tx in 0..tiles_x {
                let idx = row_base + tx as usize;
                let rect = self.deferred[idx];
                if !rect.is_empty() && (!only_visible || self.visible[idx]) {
                    self.deferred[idx] = DeferredTileRect::EMPTY;
                    self.deferred_count -= 1;
                    let next = rect.into_pixel_rect(tx, ty);
                    match run.as_mut() {
                        Some(cur)
                            if cur.x + cur.width == next.x
                                && cur.y == next.y
                                && cur.height == next.height =>
                        {
                            cur.width += next.width;
                        }
                        Some(cur) => {
                            dirty.push(*cur);
                            *cur = next;
                        }
                        None => run = Some(next),
                    }
                } else if let Some(cur) = run.take() {
                    dirty.push(cur);
                }
            }
            if let Some(cur) = run {
                dirty.push(cur);
            }
            if self.deferred_count == 0 {
                break;
            }
        }
    }

    pub(crate) fn filter_dirty(
        &mut self,
        dirty: &mut Vec<PixelRect>,
        camera: &Camera,
        scene_size: (u32, u32),
    ) {
        if self.aabbs.is_empty() || (dirty.is_empty() && self.deferred_count == 0) {
            return;
        }
        let Some(planes) = Self::frustum_planes(camera, scene_size) else {
            self.flush_tiles(dirty, false);
            return;
        };

        for (vis, aabb) in self.visible.iter_mut().zip(&self.aabbs) {
            *vis = Self::aabb_visible(aabb, &planes);
        }

        let tiles_x = self.tiles_x;
        let tex_w = self.tex_w;
        let tex_h = self.tex_h;
        self.scratch_dirty.clear();
        std::mem::swap(&mut self.scratch_dirty, dirty);

        for i in 0..self.scratch_dirty.len() {
            let r = self.scratch_dirty[i];
            if r.width == 0 || r.height == 0 || r.x >= tex_w || r.y >= tex_h {
                continue;
            }
            let rx1 = (r.x + r.width).min(tex_w);
            let ry1 = (r.y + r.height).min(tex_h);
            let tx0 = r.x >> DEFERRED_TILE_SHIFT;
            let tx1 = (rx1 - 1) >> DEFERRED_TILE_SHIFT;
            let ty0 = r.y >> DEFERRED_TILE_SHIFT;
            let ty1 = (ry1 - 1) >> DEFERRED_TILE_SHIFT;

            let mut any_vis = false;
            let mut all_vis = true;
            for ty in ty0..=ty1 {
                let row_base = (ty * tiles_x) as usize;
                for tx in tx0..=tx1 {
                    if self.visible[row_base + tx as usize] {
                        any_vis = true;
                    } else {
                        all_vis = false;
                    }
                }
            }
            if all_vis {
                dirty.push(PixelRect {
                    x: r.x,
                    y: r.y,
                    width: rx1 - r.x,
                    height: ry1 - r.y,
                });
            } else if !any_vis {
                for ty in ty0..=ty1 {
                    let row_base = (ty * tiles_x) as usize;
                    let cy0 = (ty * DEFERRED_TILE_SIZE).max(r.y);
                    let cy1 = ((ty + 1) * DEFERRED_TILE_SIZE).min(ry1);
                    for tx in tx0..=tx1 {
                        let cx0 = (tx * DEFERRED_TILE_SIZE).max(r.x);
                        let cx1 = ((tx + 1) * DEFERRED_TILE_SIZE).min(rx1);
                        let local = DeferredTileRect::from_clipped(tx, ty, cx0, cy0, cx1, cy1);
                        self.mark_deferred_local(row_base + tx as usize, local);
                    }
                }
            } else {
                for ty in ty0..=ty1 {
                    let row_base = (ty * tiles_x) as usize;
                    let cy0 = (ty * DEFERRED_TILE_SIZE).max(r.y);
                    let cy1 = ((ty + 1) * DEFERRED_TILE_SIZE).min(ry1);
                    for tx in tx0..=tx1 {
                        let idx = row_base + tx as usize;
                        let cx0 = (tx * DEFERRED_TILE_SIZE).max(r.x);
                        let cx1 = ((tx + 1) * DEFERRED_TILE_SIZE).min(rx1);
                        let local = DeferredTileRect::from_clipped(tx, ty, cx0, cy0, cx1, cy1);
                        if self.visible[idx] {
                            if !self.deferred[idx].contains(local) {
                                dirty.push(PixelRect {
                                    x: cx0,
                                    y: cy0,
                                    width: cx1 - cx0,
                                    height: cy1 - cy0,
                                });
                            }
                        } else {
                            self.mark_deferred_local(idx, local);
                        }
                    }
                }
            }
        }

        self.flush_tiles(dirty, true);
    }
}

#[derive(Default)]
pub(crate) struct StaticShadowGridCache {
    pub(crate) grid: OverlayGrid,
    ptr: usize,
    len: usize,
    map_size: (u32, u32),
    darken_scale_256: u16,
    pub(crate) valid: bool,
}

impl StaticShadowGridCache {
    pub(crate) fn ensure(
        &mut self,
        static_shadows: &[ObjectShadow],
        map_w: u32,
        map_h: u32,
        darken_scale_256: u16,
        force_rebuild: bool,
    ) {
        let ptr = static_shadows.as_ptr() as usize;
        let len = static_shadows.len();
        if !self.valid
            || force_rebuild
            || self.ptr != ptr
            || self.len != len
            || self.map_size != (map_w, map_h)
            || self.darken_scale_256 != darken_scale_256
        {
            self.grid.build(
                static_shadows
                    .iter()
                    .map(|s| s.overlay_scaled(darken_scale_256)),
                map_w,
                map_h,
            );
            self.ptr = ptr;
            self.len = len;
            self.map_size = (map_w, map_h);
            self.darken_scale_256 = darken_scale_256;
            self.valid = true;
        }
    }
}

impl Myth2RenderRig {
    pub(crate) fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        spec: RigBuildSpec<'_>,
        shared: Option<&Myth2WorldPipelines>,
    ) -> Self {
        Self::try_new(device, queue, spec, shared).expect("uncancelled rig build")
    }

    pub(crate) fn try_new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        spec: RigBuildSpec<'_>,
        shared: Option<&Myth2WorldPipelines>,
    ) -> Option<Self> {
        let cancelled = || {
            spec.progress
                .is_some_and(crate::startup::LoadProgress::is_cancelled)
        };
        if cancelled() {
            return None;
        }
        let mut scene_scale = None;
        let scene_size = mandrake_render::SceneScaleTarget::ensure(
            &mut scene_scale,
            &device,
            spec.output_size,
            spec.resolution_scale,
            spec.scene_format,
            spec.interface_format,
        )
        .map_or(spec.output_size, mandrake_render::SceneScaleTarget::size);

        let render_config = RenderPipelineConfig {
            width: scene_size.0,
            height: scene_size.1,
            target_format: spec.scene_format,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };

        let (mut terrain_renderer, model_renderer, billboard_renderer, reflection_edge) =
            match shared {
                Some(s) => (
                    s.terrain.sharing_pipelines(&device, &queue, &render_config),
                    s.models.sharing_pipelines(&device, &queue),
                    s.billboards.sharing_pipelines(&device, &queue),
                    spec.reflection_soft_edge.then(|| {
                        s.reflection_edge
                            .get_or_init(|| {
                                mandrake_render::ReflectionEdge::new(&device, &render_config)
                            })
                            .sharing_pipelines(&device, &render_config)
                    }),
                ),
                None => (
                    TerrainRenderer::new(&device, &queue, &render_config),
                    ModelRenderer::with_reflection_format(
                        &device,
                        &queue,
                        &render_config,
                        spec.interface_format,
                    ),
                    BillboardRenderer::with_interface_format(
                        &device,
                        &queue,
                        &render_config,
                        spec.interface_format,
                    ),
                    spec.reflection_soft_edge
                        .then(|| mandrake_render::ReflectionEdge::new(&device, &render_config)),
                ),
            };
        terrain_renderer.set_detail(&device, &queue, spec.landscape_detail);
        let point_shadow_atlas = mandrake_render::PointLightShadowAtlas::new_lazy(
            shared.map(|s| Arc::clone(&s.point_shadow)),
        );
        let sun_shadow_map =
            mandrake_render::SunShadowMap::new_lazy(Some(point_shadow_atlas.shared_pipelines()));

        let translucent_batch = TranslucentBatch::new(&device);
        let category2_batch = TranslucentBatch::new(&device);
        let reflection_batch = mandrake_render::ReflectionBatch::new(&device);
        if cancelled() {
            return None;
        }
        let (mut model_meshes, mut model_instances) = load_model_instances_with_hd_sprites(
            &device,
            &queue,
            &model_renderer,
            spec.archive,
            spec.large_archive,
            spec.mesh_tag,
            spec.hd_sprites,
            spec.hd_sprite_packs,
        );
        if cancelled() {
            return None;
        }
        if let Some(progress) = spec.progress {
            progress.set_fraction(36);
        }

        let mut streamer =
            crate::asset_stream::AssetStreamer::new(spec.async_streaming, spec.stream_budget_mb);
        let incremental_streaming =
            matches!(spec.mode, RigBuildMode::Incremental) && spec.async_streaming;

        let (mut sprite_mgr, deferred_hd_plan) =
            ClientSpriteManager::build_with_hd_sprites_streaming(
                &device,
                &queue,
                &billboard_renderer.texture_bind_group_layout,
                spec.archive,
                spec.large_archive,
                spec.mesh_tag,
                spec.connectors,
                spec.interface_collection,
                Some(&corpse::EngineDeathGroups::of(&spec.sim.engine)),
                object_bounds::mons_postprocess_of(spec.sim),
                &spec.scenery_objects.team_colours,
                spec.hd_sprites,
                spec.hd_sprite_packs,
                spec.progress,
                incremental_streaming && spec.hd_sprites,
            );
        if cancelled() {
            return None;
        }
        if let Some(plan) = deferred_hd_plan {
            for (priority, job) in plan.jobs {
                streamer.submit(
                    priority,
                    crate::asset_stream::StreamDecodeJob::BindHdCollection(Box::new(job)),
                );
            }
        }
        if incremental_streaming && spec.detail_textures && spec.landscape_detail.is_none() {
            let limits = device.limits();
            let batch_id = streamer.next_batch_id();
            if let Some(job) = crate::map_load::prepare_landscape_detail_job(
                batch_id,
                mandrake_render::upload_budget::UploadPriority::High,
                spec.detail_packs,
                spec.archive,
                spec.large_archive,
                spec.mesh_tag,
                (
                    limits.max_texture_dimension_2d,
                    limits.max_texture_array_layers,
                ),
            ) {
                streamer.submit(
                    mandrake_render::upload_budget::UploadPriority::High,
                    crate::asset_stream::StreamDecodeJob::LandscapeDetail(Box::new(job)),
                );
            }
        }
        sprite_mgr.interface_colors = spec.interface_colors;
        sprite_mgr.scenery_objects = spec.scenery_objects;

        let (ticks_without_engine, single_frame_ticks, supplied_ripple) = match spec.mode {
            RigBuildMode::Incremental => (0, None, None),
            RigBuildMode::SingleFrame(single) => {
                sprite_mgr.projfx_log = single.projfx_log;
                (
                    single.ticks_without_engine,
                    Some(single.ticks),
                    Some(single.mesh_ripple),
                )
            }
        };

        {
            let archives: Vec<&TagArchive> = spec
                .large_archive
                .into_iter()
                .chain(std::iter::once(spec.archive))
                .collect();
            attach_model_media(
                &device,
                &model_renderer,
                &mut model_instances,
                &model_meshes,
                &archives,
                &mut sprite_mgr.scenery_objects.media,
            );
        }

        follow_sim_model_animations(
            &mut model_instances,
            spec.sim,
            &mut sprite_mgr.scenery_objects.media,
        );
        for _ in 0..ticks_without_engine {
            tick_model_animations(&mut model_instances);
        }

        let mut model_effect_meshes = crate::model_effects::EffectMeshCache::default();
        let _ = crate::model_effects::follow_sim_model_effects(
            &mut model_instances,
            &mut model_meshes,
            spec.sim,
            &mut crate::model_effects::EffectMeshes {
                device: &device,
                queue: &queue,
                renderer: &model_renderer,
                source: crate::model_instances::ModelTagSource {
                    small: spec.archive,
                    extra: crate::model_instances::model_archives(),
                    large: spec.large_archive,
                },
                cache: &mut model_effect_meshes,
            },
            &mut sprite_mgr.scenery_objects.media,
        );

        let mesh_ripple = supplied_ripple.unwrap_or_else(|| {
            crate::mesh_ripple::MeshRipple::new(
                sprite_mgr
                    .scenery_objects
                    .media
                    .as_deref()
                    .and_then(|m| m.lod.as_ref()),
            )
        });
        if cancelled() {
            return None;
        }
        let terrain_mesh = build_terrain_mesh(
            &device,
            mesh_ripple.mesh(spec.mesh_tag),
            CELL_SIZE,
            sprite_mgr.scenery_objects.media.as_deref(),
            spec.landscape_detail,
            mesh_ripple.lod(),
        );
        if cancelled() {
            return None;
        }

        let mut water = match (
            spec.m3_map,
            spec.water,
            sprite_mgr.scenery_objects.media.as_deref(),
        ) {
            (None, Some(settings), Some(map)) => {
                let shared_water = shared.map(|s| {
                    s.water
                        .get_or_init(|| mandrake_render::water::SharedWaterPipelines::new(&device))
                });
                let mut water = mandrake_render::water::WaterShading::new_with_shared(
                    &device,
                    &queue,
                    &terrain_renderer,
                    mesh_ripple.mesh(spec.mesh_tag),
                    CELL_SIZE,
                    map.surface,
                    settings,
                    billboard_renderer.interface_format,
                    &billboard_renderer,
                    shared_water,
                );
                water.update_terrain(
                    &device,
                    &queue,
                    mesh_ripple.mesh(spec.mesh_tag),
                    &terrain_mesh,
                );
                if cancelled() {
                    return None;
                }
                let has_detail = !terrain_mesh.is_plain_grid()
                    && terrain_renderer.detail_textures.is_some()
                    && terrain_mesh.detail_buffer.is_some();
                water.prewarm(has_detail, spec.reflection_soft_edge);
                Some(water)
            }
            _ => None,
        };
        if cancelled() {
            return None;
        }

        let fire = spec.fire_enhanced.then(|| {
            mandrake_render::fire::FireShading::new(&device, &render_config, &billboard_renderer)
        });
        if cancelled() {
            return None;
        }
        let gtao = spec
            .ao_config
            .is_enabled()
            .then(|| mandrake_render::GtaoPass::new(&device, render_config.target_format));
        if let Some(progress) = spec.progress {
            progress.set_fraction(250);
        }

        let mut scenery_animator = scenery::SceneryAnimator::new(
            spec.mesh_tag,
            &sprite_mgr.scenery_objects,
            &sprite_mgr.scenery_visuals,
        );
        info!(
            "{} animating scenery objects (scen flag 0x40)",
            scenery_animator.count()
        );

        let baked_shadow_scale_256 = baked_shadow_scale_for_sun(spec.sun_shadow_strength);
        let initial_local_time = media::local_time(spec.sim.current_tick);
        let (
            static_scenery_cache,
            scenery_billboards,
            scenery_ripples,
            scenery_ripples_time,
            static_shadows,
            static_lights,
            landscape,
        ) = if let Some(ticks) = single_frame_ticks {
            for _ in 0..ticks {
                scenery_animator.tick(&sprite_mgr.scenery_visuals);
            }
            (
                StaticSceneryCache::default(),
                Vec::new(),
                Vec::new(),
                None,
                Vec::new(),
                Vec::new(),
                None,
            )
        } else {
            if cancelled() {
                return None;
            }
            let (static_scenery_cache, scenery_billboards, scenery_ripples, static_shadows) =
                StaticSceneryCache::build_initial(
                    spec.mesh_tag,
                    spec.connectors,
                    &mut sprite_mgr,
                    &scenery_animator,
                    initial_local_time,
                    spec.camera_eye,
                    spec.fire_enhanced,
                    0,
                );
            if cancelled() {
                return None;
            }
            let bed = repainted_water_bed(
                spec.terrain_texture,
                water.as_ref(),
                spec.water,
                sprite_mgr.scenery_objects.media.as_deref(),
                spec.mesh_tag,
            );
            if cancelled() {
                return None;
            }
            let landscape = match spec.terrain_texture {
                Some(original) => {
                    let tex = bed.as_ref().unwrap_or(original);
                    let mut texels = LandscapeTexels::new(tex, &spec.mesh_tag.landscape_shading);
                    texels.prepare_stains();
                    let overlays: Vec<ShadeOverlay<'_>> = static_shadows
                        .iter()
                        .map(|s| s.overlay_scaled(baked_shadow_scale_256))
                        .chain(
                            animating_shadow_overlays(&model_instances)
                                .into_iter()
                                .map(|o| scale_darken_overlay(o, baked_shadow_scale_256)),
                        )
                        .collect();
                    if cancelled() {
                        return None;
                    }
                    let rgba = texels.rgba_tracking(&overlays);
                    if cancelled() {
                        return None;
                    }
                    if let Some(water) = water.as_mut() {
                        let map_rgba = resolve_water_map_rgba(
                            spec.water_color_texture,
                            bed.as_ref(),
                            original,
                            &texels,
                            &rgba,
                            &spec.mesh_tag.landscape_shading,
                            &overlays,
                        );
                        water.set_landscape(&queue, spec.mesh_tag, &texels, &map_rgba);
                    }
                    let texture = terrain_renderer.create_landscape_texture(
                        &device,
                        &queue,
                        texels.width,
                        texels.height,
                        &rgba,
                    );
                    Some((texels, texture))
                }
                None => None,
            };
            let static_lights = crate::lighting::extract_static_torch_lights(
                &static_shadows,
                spec.sim,
                spec.mesh_tag,
            );
            (
                static_scenery_cache,
                scenery_billboards,
                scenery_ripples,
                Some(initial_local_time),
                static_shadows,
                static_lights,
                landscape,
            )
        };

        let deferred_tiles = landscape
            .as_ref()
            .map(|(texels, _)| {
                DeferredLandscapeTiles::from_mesh(spec.mesh_tag, texels.width, texels.height)
            })
            .unwrap_or_default();

        if cancelled() {
            return None;
        }
        let m3_gpu = spec.m3_map.map(|loaded| {
            mandrake_m3_in_m2_render::M3InM2Gpu::new(
                &device,
                &queue,
                &terrain_renderer,
                &render_config,
                spec.interface_format,
                &loaded.map,
                &loaded.visuals,
            )
        });

        let static_scenery_index = StaticSceneryIndex::build(
            &scenery_billboards,
            spec.mesh_tag.cell_width,
            spec.mesh_tag.cell_height,
        );

        Some(Self {
            device,
            queue,
            terrain_renderer,
            terrain_mesh,
            mesh_ripple,
            media_time: None,
            landscape,
            static_shadows,
            static_lights,
            moving_shadows: Vec::new(),
            baked_shadow_scale_256,
            landscape_edits_applied: 0,
            stain_random: LocalRandom::new(0),
            scene_scale,
            reflection_edge,
            m3_gpu,
            point_shadow_atlas,
            sun_shadow_map,
            water,
            water_enabled: true,
            fire,
            gtao,
            ao_config: spec.ao_config,
            render_config,
            ripple_sources: Default::default(),
            ripple_clock: None,
            model_renderer,
            model_meshes,
            model_instances,
            model_effect_meshes,
            translucent_batch,
            category2_batch,
            reflection_batch,
            billboard_renderer,
            sprite_mgr,
            team_cache_tick: None,
            scenery_billboards,
            billboard_scratch: Vec::new(),
            scenery_ripples,
            scenery_ripples_time,
            scenery_animator,
            scenery_shadow_rects: Vec::new(),
            landscape_upload: LandscapeUpload::default(),
            static_shadow_grid: StaticShadowGridCache::default(),
            overlay_diff_scratch: OverlayDiffScratch::default(),
            deferred_tiles,
            static_scenery_index,
            static_scenery_gen: 0,
            static_ripples_gen: 0,
            static_scenery_cache,
            dynamic_scenery_cache: DynamicSceneryCache::default(),
            frame_caches: Myth2FrameCaches::default(),
            streamer,
            pending_detail: None,
            scenery_hd_dirty: false,
        })
    }

    pub(crate) fn pump_streaming(
        &mut self,
        mesh_tag: &MeshTag,
        connectors: &MeshConnectorList,
        local_time: i32,
        camera_eye: [f32; 3],
    ) -> Option<Arc<mandrake_render::detail::LandscapeDetail>> {
        if self.streamer.is_idle() && !self.scenery_hd_dirty {
            return None;
        }
        self.run_streaming_step(mesh_tag, connectors, local_time, camera_eye, false)
    }

    pub(crate) fn drain_streaming_sync(
        &mut self,
        mesh_tag: &MeshTag,
        connectors: &MeshConnectorList,
        local_time: i32,
        camera_eye: [f32; 3],
    ) -> Option<Arc<mandrake_render::detail::LandscapeDetail>> {
        if self.streamer.is_idle() && !self.scenery_hd_dirty {
            return None;
        }
        self.run_streaming_step(mesh_tag, connectors, local_time, camera_eye, true)
    }

    fn run_streaming_step(
        &mut self,
        mesh_tag: &MeshTag,
        connectors: &MeshConnectorList,
        local_time: i32,
        camera_eye: [f32; 3],
        blocking: bool,
    ) -> Option<Arc<mandrake_render::detail::LandscapeDetail>> {
        use crate::asset_stream::{StreamUploadOutcome, StreamUploadPayload};

        let mut finished_detail: Option<(
            mandrake_render::detail::DetailTextures,
            Arc<mandrake_render::detail::LandscapeDetail>,
        )> = None;
        let mut upgraded: BTreeMap<usize, [f32; 2]> = BTreeMap::new();
        let mut scenery_dirty = false;

        let streamer = &mut self.streamer;
        let sprite_mgr = &mut self.sprite_mgr;
        let terrain_renderer = &mut self.terrain_renderer;
        let pending_detail = &mut self.pending_detail;
        let device = &self.device;
        let queue = &self.queue;
        let atlas_layout = &self.billboard_renderer.texture_bind_group_layout;

        let mut handle_payload = |payload: StreamUploadPayload| -> StreamUploadOutcome {
            match payload {
                StreamUploadPayload::LandscapeDetailStart(start) => {
                    let layout = terrain_renderer.detail_bind_group_layout(device).clone();
                    let textures = mandrake_render::detail::DetailTextures::allocate_empty(
                        device,
                        &layout,
                        start.width,
                        start.height,
                        start.layers,
                        start.mips,
                    );
                    if start.total_to_upload == 0 {
                        finished_detail = Some((textures, start.detail));
                        *pending_detail = None;
                    } else {
                        *pending_detail = Some(PendingLandscapeDetail {
                            batch_id: start.batch_id,
                            detail: start.detail,
                            textures,
                            remaining_layers: start.total_to_upload,
                        });
                    }
                    StreamUploadOutcome::NONE
                }
                StreamUploadPayload::LandscapeDetailLayer(layer) => {
                    let mut uploaded = 0usize;
                    let mut completed = false;
                    if let Some(pending) = pending_detail.as_mut()
                        && pending.batch_id == layer.batch_id
                    {
                        uploaded = pending.textures.upload_layer(
                            queue,
                            layer.layer_index,
                            &layer.mip_chain,
                        );
                        pending.remaining_layers = pending.remaining_layers.saturating_sub(1);
                        if pending.remaining_layers == 0 {
                            completed = true;
                        }
                    }
                    if completed && let Some(done) = pending_detail.take() {
                        finished_detail = Some((done.textures, done.detail));
                    }
                    StreamUploadOutcome::detail_layer(uploaded)
                }
                StreamUploadPayload::HdCollectionBound { coll_id, bound } => {
                    sprite_mgr.attach_hd_detail_collection(
                        coll_id,
                        bound,
                        device,
                        queue,
                        atlas_layout,
                    );
                    StreamUploadOutcome::NONE
                }
                StreamUploadPayload::HdAtlasCells(cells) => {
                    let any: &mut dyn std::any::Any = &mut *sprite_mgr.atlas;
                    let bytes =
                        any.downcast_mut::<mandrake_render::TextureAtlas>()
                            .map_or(0, |atlas| {
                                atlas.replace_frames_from_cell(
                                    device,
                                    queue,
                                    atlas_layout,
                                    &cells.cell,
                                    &cells.targets,
                                )
                            });
                    if bytes > 0 {
                        scenery_dirty |= cells.is_scenery;
                        let entry = upgraded.entry(cells.base_atlas_idx).or_insert([1.0, 1.0]);
                        if let Some(r) = cells.world_size_ratio {
                            *entry = r;
                        }
                    }
                    StreamUploadOutcome::hd_upgrade(bytes)
                }
                StreamUploadPayload::M3DetailStart(_)
                | StreamUploadPayload::M3DetailLayer { .. }
                | StreamUploadPayload::M3TxstReady { .. } => StreamUploadOutcome::NONE,
            }
        };

        if blocking || !streamer.is_enabled() {
            streamer.drain_all_blocking(&mut handle_payload);
        } else {
            streamer.pump_uploads(&mut handle_payload);
        }

        if !upgraded.is_empty() {
            self.sprite_mgr.apply_hd_atlas_batch(&upgraded);
            self.dynamic_scenery_cache.billboard_key = None;
            self.dynamic_scenery_cache.shadow_key = None;
            self.frame_caches.invalidate_sprites();
        }
        self.scenery_hd_dirty |= scenery_dirty;
        if should_rebuild_static_scenery(
            self.scenery_hd_dirty,
            blocking,
            self.streamer.is_enabled(),
            self.streamer.has_pending_scenery_hd(),
        ) {
            self.scenery_hd_dirty = false;
            self.static_scenery_cache.rebuild_billboards_for_hd_upgrade(
                mesh_tag,
                connectors,
                &self.sprite_mgr,
                &self.scenery_animator,
                local_time,
                camera_eye,
                self.fire.is_some(),
                self.frame_caches.media_revision,
                &mut self.scenery_billboards,
                &mut self.scenery_ripples,
            );
            self.scenery_ripples_time = Some(local_time);
            self.static_ripples_gen = self.static_ripples_gen.wrapping_add(1);
            self.on_static_scenery_rebuilt(mesh_tag);
        }

        if let Some((detail_textures, detail)) = finished_detail {
            self.terrain_renderer
                .attach_detail_textures(Some(detail_textures));
            self.terrain_mesh = build_terrain_mesh(
                &self.device,
                self.mesh_ripple.mesh(mesh_tag),
                CELL_SIZE,
                self.sprite_mgr.scenery_objects.media.as_deref(),
                Some(&detail),
                self.mesh_ripple.lod(),
            );
            self.media_time = None;
            if let Some(water) = self.water.as_mut() {
                water.update_terrain(
                    &self.device,
                    &self.queue,
                    self.mesh_ripple.mesh(mesh_tag),
                    &self.terrain_mesh,
                );
            }
            return Some(detail);
        }
        None
    }

    pub(crate) fn set_fire_enhanced(&mut self, enabled: bool) {
        if enabled {
            if self.fire.is_none() {
                self.fire = Some(mandrake_render::fire::FireShading::new(
                    &self.device,
                    &self.render_config,
                    &self.billboard_renderer,
                ));
            }
        } else {
            self.fire = None;
        }
    }

    pub(crate) fn set_ao_config(&mut self, config: mandrake_render::GtaoConfig) {
        self.ao_config = config;
        if config.is_enabled() {
            if self.gtao.is_none() {
                self.gtao = Some(mandrake_render::GtaoPass::new(
                    &self.device,
                    self.render_config.target_format,
                ));
            }
        } else if let Some(gtao) = self.gtao.as_mut() {
            gtao.release_targets();
        }
    }

    pub(crate) fn set_water_enabled(&mut self, enabled: bool) -> bool {
        self.water_enabled = enabled;
        !enabled || self.water.is_some()
    }

    pub(crate) fn scene_size(&self, output_size: (u32, u32)) -> (u32, u32) {
        self.scene_scale
            .as_ref()
            .map_or(output_size, mandrake_render::SceneScaleTarget::size)
    }

    pub(crate) fn ensure_scene_scale(
        &mut self,
        output_size: (u32, u32),
        resolution_scale: f32,
        scene_format: wgpu::TextureFormat,
        interface_format: wgpu::TextureFormat,
    ) -> (u32, u32) {
        mandrake_render::SceneScaleTarget::ensure(
            &mut self.scene_scale,
            &self.device,
            output_size,
            resolution_scale,
            scene_format,
            interface_format,
        )
        .map_or(output_size, mandrake_render::SceneScaleTarget::size)
    }

    pub(crate) fn sync_media(&mut self, encoder: &mut wgpu::CommandEncoder, local_time: i32) {
        if self.media_time != Some(local_time) {
            self.media_time = Some(local_time);
            self.terrain_mesh.update_media(
                &self.device,
                &self.queue,
                encoder,
                local_time,
                &mandrake_math::engine::trig_tables().sine,
            );
        }
    }

    pub(crate) fn sync_media_now(&mut self, local_time: i32) {
        if self.media_time == Some(local_time) {
            return;
        }
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Media Update Encoder"),
            });
        self.sync_media(&mut encoder, local_time);
        self.queue.submit(std::iter::once(encoder.finish()));
    }

    pub(crate) fn update_water_frame(
        &mut self,
        local_time: i32,
        scene_size: (u32, u32),
        wall_seconds: f64,
        wind: Option<[i32; 3]>,
        flush_waves: bool,
    ) {
        if let Some(water) = self.water.as_mut() {
            water.update(&self.queue, local_time);
            water.ensure_reflection_layer(&self.device, scene_size);
            water.set_wind(&self.queue, wall_seconds, wind);
            if flush_waves {
                water.flush_waves(&self.queue);
                water.set_wind(&self.queue, wall_seconds, wind);
            }
        }
    }

    pub(crate) fn step_water_ripples(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        world: &crate::world_view::WorldView,
        dt: f32,
    ) {
        if let Some(water) = self.water.as_mut().filter(|w| w.has_ripples()) {
            let effects = self
                .sprite_mgr
                .scenery_objects
                .media
                .as_deref()
                .map_or(&[][..], |m| &m.effect_sprites[..]);
            let disturbances = self.ripple_sources.gather(world, effects);
            water.step_ripples(&self.queue, encoder, dt, &disturbances);
        }
    }

    pub(crate) fn update_team_cache(&mut self, sim: &Simulation) {
        if self.team_cache_tick != Some(sim.current_tick) {
            self.team_cache_tick = Some(sim.current_tick);
            self.sprite_mgr.update_team_cache(
                &self.device,
                &self.queue,
                &self.billboard_renderer.texture_bind_group_layout,
                sim,
            );
        }
    }

    pub(crate) fn on_static_scenery_rebuilt(&mut self, mesh_tag: &MeshTag) {
        self.static_scenery_index = StaticSceneryIndex::build(
            &self.scenery_billboards,
            mesh_tag.cell_width,
            mesh_tag.cell_height,
        );
        self.static_scenery_gen = self.static_scenery_gen.wrapping_add(1);
    }

    pub(crate) fn scenery_billboards_for_frame(
        &mut self,
        mesh_tag: &MeshTag,
        local_time: i32,
        eye: [f32; 3],
        fraction: i32,
    ) -> (Vec<BillboardInstance>, Vec<ObjectShadow>) {
        if self.scenery_ripples_time != Some(local_time) {
            self.scenery_ripples_time = Some(local_time);
            if !self.scenery_ripples.is_empty()
                && let Some(map_media) = self.sprite_mgr.scenery_objects.media.as_deref()
            {
                apply_reflection_ripples(
                    &mut self.scenery_billboards,
                    &self.scenery_ripples,
                    map_media,
                    local_time,
                );
                self.static_ripples_gen = self.static_ripples_gen.wrapping_add(1);
            }
        }
        let history_shape = !self.sprite_mgr.scenery_objects.history.is_empty()
            && crate::object_history::shows_history_shape(fraction);
        let media_ptr = self
            .sprite_mgr
            .scenery_objects
            .media
            .as_deref()
            .map_or(0, |m| m as *const _ as usize);
        let shadow_key = DynamicSceneryShadowKey {
            objects_gen: self.sprite_mgr.scenery_objects.generation,
            anim_gen: self.scenery_animator.generation(),
            history_shape,
            media_ptr,
            media_revision: self.frame_caches.media_revision,
        };
        let camera_ground = scenery::engine_ground_point(mesh_tag, [eye[0], eye[2]]);
        let fire_enhanced = self.fire.is_some();
        let billboard_key = DynamicSceneryBillboardKey {
            shadow: shadow_key,
            camera_ground,
            local_time: if media_ptr != 0 { local_time } else { 0 },
            fire_enhanced,
        };
        let need_shadows = self.dynamic_scenery_cache.shadow_key != Some(shadow_key);
        let need_billboards =
            need_shadows || self.dynamic_scenery_cache.billboard_key != Some(billboard_key);
        if need_billboards {
            let (mut dynamic_scenery, dynamic_ripples, moving_shadows) =
                generate_scenery_billboards_with_options(
                    mesh_tag,
                    &self.sprite_mgr,
                    local_time,
                    SceneryView {
                        camera: camera_ground,
                        animator: &self.scenery_animator,
                        history_shape,
                    },
                    SceneryPart::Dynamic,
                    fire_enhanced,
                    need_shadows,
                );
            if let Some(map_media) = self.sprite_mgr.scenery_objects.media.as_deref() {
                apply_reflection_ripples(
                    &mut dynamic_scenery,
                    &dynamic_ripples,
                    map_media,
                    local_time,
                );
            }
            self.dynamic_scenery_cache.billboards = dynamic_scenery;
            self.dynamic_scenery_cache.billboard_key = Some(billboard_key);
            if need_shadows {
                self.dynamic_scenery_cache.shadows = moving_shadows;
                self.dynamic_scenery_cache.shadow_key = Some(shadow_key);
            }
        }
        self.dynamic_scenery_cache.staged = true;
        (Vec::new(), Vec::new())
    }

    pub(crate) fn single_frame_scenery(
        &self,
        mesh_tag: &MeshTag,
        connectors: &MeshConnectorList,
        _sim: &Simulation,
        local_time: i32,
        eye: [f32; 3],
        fraction: i32,
    ) -> (Vec<BillboardInstance>, Vec<ObjectShadow>) {
        let (mut all_billboards, _, object_shadows) = generate_scenery_billboards_with_fire(
            mesh_tag,
            &self.sprite_mgr,
            local_time,
            SceneryView::new(mesh_tag, eye, &self.scenery_animator, fraction),
            SceneryPart::All,
            self.fire.is_some(),
        );
        all_billboards.extend(generate_connector_billboards(
            mesh_tag,
            connectors,
            &self.sprite_mgr,
        ));
        (all_billboards, object_shadows)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync_models_and_terrain_after_tick(
        &mut self,
        mesh_tag: &MeshTag,
        sim: &Simulation,
        archive: &TagArchive,
        large_archive: Option<&TagArchive>,
        landscape_detail: Option<&mandrake_render::detail::LandscapeDetail>,
        force_terrain_rebuild: bool,
        submit_media_immediately: bool,
    ) {
        let cells_released = crate::model_effects::follow_sim_model_effects(
            &mut self.model_instances,
            &mut self.model_meshes,
            sim,
            &mut crate::model_effects::EffectMeshes {
                device: &self.device,
                queue: &self.queue,
                renderer: &self.model_renderer,
                source: crate::model_instances::ModelTagSource {
                    small: archive,
                    extra: crate::model_instances::model_archives(),
                    large: large_archive,
                },
                cache: &mut self.model_effect_meshes,
            },
            &mut self.sprite_mgr.scenery_objects.media,
        );
        if cells_released {
            self.frame_caches.media_revision = self.frame_caches.media_revision.wrapping_add(1);
        }
        let ripple = self.mesh_ripple.follow(mesh_tag, &sim.engine);
        let sine = &mandrake_math::engine::trig_tables().sine;
        let mut rebuild = force_terrain_rebuild || cells_released;
        if !rebuild && (ripple.lod_changed || !ripple.cells.is_empty()) {
            let start = crate::clock::Instant::now();
            let heights = self
                .terrain_mesh
                .apply_cell_heights(&self.queue, &ripple.cells, sine);
            let words = if ripple.lod_changed {
                let upload = self.terrain_mesh.apply_lod_words(
                    &self.device,
                    &self.queue,
                    self.mesh_ripple.lod(),
                    sine,
                );
                rebuild = upload.is_none();
                upload
            } else {
                None
            };
            if let Some(water) = self.water.as_mut() {
                water.update_terrain(
                    &self.device,
                    &self.queue,
                    self.mesh_ripple.mesh(mesh_tag),
                    &self.terrain_mesh,
                );
            }
            tracing::debug!(
                target: "mesh_ripple",
                "tick {}: {} cells moved, {heights:?}, LOD words {}{words:?} in {:?}",
                sim.current_tick,
                ripple.cells.len(),
                if ripple.lod_changed { "changed " } else { "kept" },
                start.elapsed()
            );
        }
        if rebuild {
            self.terrain_mesh = build_terrain_mesh(
                &self.device,
                self.mesh_ripple.mesh(mesh_tag),
                CELL_SIZE,
                self.sprite_mgr.scenery_objects.media.as_deref(),
                landscape_detail,
                self.mesh_ripple.lod(),
            );
            self.media_time = None;
            if submit_media_immediately {
                self.sync_media_now(media::local_time(sim.current_tick));
            }
            if let Some(water) = self.water.as_mut() {
                water.update_terrain(
                    &self.device,
                    &self.queue,
                    self.mesh_ripple.mesh(mesh_tag),
                    &self.terrain_mesh,
                );
            }
        }
    }

    pub(crate) fn render_world_frame(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: RigFrame<'_>,
        targets: RigTargets<'_>,
        passes: WorldPasses,
        timer: Option<&GpuTimer>,
        clock: &mut Option<FrameClock>,
    ) -> RigFrameOutput {
        self.prepare_and_encode_world(
            encoder,
            frame,
            targets,
            passes,
            timer,
            clock,
            |_, _, _, _, _, _, _| {},
        )
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    pub(crate) fn prepare_and_encode_world(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: RigFrame<'_>,
        targets: RigTargets<'_>,
        passes: WorldPasses,
        timer: Option<&GpuTimer>,
        clock: &mut Option<FrameClock>,
        after_prepare: impl FnOnce(
            &Myth2Gpu<'_, '_>,
            &Myth2World<'_>,
            &WorldTargets<'_>,
            Option<&wgpu::BindGroup>,
            &mut Option<mandrake_render::water::WaterShading>,
            &mut Option<mandrake_render::fire::FireShading>,
            Option<&mandrake_render::SceneScaleTarget>,
        ),
    ) -> RigFrameOutput {
        crate::model_instances::update_animated_model_materials(
            &mut self.model_instances,
            &self.model_meshes,
            frame.local_time,
        );
        let device = &self.device;
        let queue = &self.queue;
        let terrain_renderer = &mut self.terrain_renderer;
        let terrain_mesh = &self.terrain_mesh;
        let model_renderer = &self.model_renderer;
        let billboard_renderer = &mut self.billboard_renderer;
        let sprite_mgr = &self.sprite_mgr;
        let model_instances = &self.model_instances;
        let model_meshes = &self.model_meshes;
        let category2_batch = &mut self.category2_batch;
        let reflection_batch = &mut self.reflection_batch;
        let translucent_batch = &mut self.translucent_batch;
        let reflection_edge = self.reflection_edge.as_ref();
        let point_shadow_atlas = &self.point_shadow_atlas;
        let sun_shadow_map = &self.sun_shadow_map;
        let static_shadows = &self.static_shadows;
        let static_lights = &self.static_lights;
        let landscape = &mut self.landscape;
        let scenery_shadow_rects = &mut self.scenery_shadow_rects;
        let landscape_upload = &mut self.landscape_upload;
        let static_shadow_grid = &mut self.static_shadow_grid;
        let overlay_diff_scratch = &mut self.overlay_diff_scratch;
        let deferred_tiles = &mut self.deferred_tiles;
        let landscape_edits_applied = &mut self.landscape_edits_applied;
        let stain_random = &mut self.stain_random;
        let moving_shadows = &mut self.moving_shadows;
        let water_enabled = self.water_enabled;
        let baked_shadow_scale_256 = &mut self.baked_shadow_scale_256;
        let next_baked_shadow_scale =
            baked_shadow_scale_for_sun(frame.lighting.sun.map(|s| s.shadow_strength));
        let water = &mut self.water;
        let fire = &mut self.fire;
        let gtao = &mut self.gtao;
        let ao_config = self.ao_config;
        let default_target_format = self.render_config.target_format;
        let m3_gpu = &mut self.m3_gpu;
        let scene_scale = self.scene_scale.as_ref();
        let staged = std::mem::take(&mut self.dynamic_scenery_cache.staged);
        let frame_scenery = if staged && frame.scenery.0.is_empty() && frame.scenery.1.is_empty() {
            FrameScenery::Staged {
                static_all: &self.scenery_billboards,
                static_index: &self.static_scenery_index,
                static_gen: self.static_scenery_gen,
                static_ripples_gen: self.static_ripples_gen,
                dynamic_billboards: &self.dynamic_scenery_cache.billboards,
                dynamic_shadows: &self.dynamic_scenery_cache.shadows,
                scratch: std::mem::take(&mut self.billboard_scratch),
            }
        } else {
            FrameScenery::Direct(frame.scenery.0, frame.scenery.1)
        };
        let frame_caches = &mut self.frame_caches;

        let fire_enhanced = fire.is_some();
        let mut fire_state = frame.fire_state;
        let scene_size = frame.scene_size;
        let fire_time = frame.fire_time;
        let camera = frame.camera;
        let mesh_tag = frame.mesh_tag;
        let sim_tick = frame.sim.current_tick;
        let animator_fraction = frame.animator.fraction();
        let landscape_mode = frame.landscape;

        let scene = {
            let terrain_ref: &TerrainRenderer = &*terrain_renderer;
            let mut myth2 = Myth2Gpu {
                device,
                queue,
                terrain_renderer: terrain_ref,
                terrain_mesh,
                model_renderer,
                billboard_renderer,
                sprite_mgr,
                model_instances,
                model_meshes,
                category2_batch,
                reflection_batch,
                translucent_batch,
                reflection_edge,
                point_shadow_atlas,
                sun_shadow_map,
                fire_state: fire_state.as_deref_mut(),
                gtao: None,
            };
            Myth2World::prepare(
                &Myth2View {
                    mesh_tag,
                    sim: frame.sim,
                    world: frame.world,
                    camera,
                    size: scene_size,
                    bars: frame.bars,
                    animator: frame.animator,
                    interface: frame.interface,
                    local_time: frame.local_time,
                    band: frame.band,
                    gesture: frame.gesture,
                    markers: frame.markers,
                    particles: frame.particles,
                    local_projectiles: frame.local_projectiles,
                    local_overlays: frame.local_overlays,
                    sampling: frame.sampling,
                    sprite_filter: frame.sprite_filter,
                    fog: frame.fog,
                    lighting: Some(Myth2Lighting {
                        ambient_tint: frame.lighting.ambient_tint,
                        enabled: frame.lighting.enabled,
                        intensity: frame.lighting.light_intensity,
                        static_lights,
                        point_shadows: frame.lighting.point_shadows,
                        sun: frame.lighting.sun,
                    }),
                    fire_enhanced,
                    fire_time,
                    fire_paused: frame.fire_paused,
                    fire_static_lights: static_lights,
                    m3_lightmap: frame.m3_lightmap,
                },
                &mut myth2,
                frame_scenery,
                frame_caches,
                frame.lightning_random,
                clock,
                |new_shadows| {
                    if let Some(m3_gpu) = m3_gpu.as_mut() {
                        let edits = match landscape_mode {
                            RigLandscapeMode::Incremental { edits }
                            | RigLandscapeMode::Whole { edits, .. } => edits,
                        };
                        crate::m3_in_m2_adapter::update_m3_landscape_edits_and_shadows(
                            m3_gpu,
                            device,
                            queue,
                            encoder,
                            sprite_mgr,
                            edits,
                            &new_shadows,
                        );
                        return;
                    }
                    match landscape_mode {
                        RigLandscapeMode::Incremental { edits } => {
                            upload_landscape_changes(
                                LandscapeChangeContext {
                                    device,
                                    queue,
                                    sprite_mgr,
                                    model_instances,
                                    static_shadows,
                                    landscape,
                                    scenery_shadow_rects,
                                    landscape_upload,
                                    static_shadow_grid,
                                    overlay_diff_scratch,
                                    deferred_tiles,
                                    camera,
                                    scene_size,
                                    landscape_edits_applied,
                                    stain_random,
                                    moving_shadows,
                                    baked_shadow_scale_256,
                                },
                                edits,
                                new_shadows,
                                next_baked_shadow_scale,
                                encoder,
                            );
                        }
                        RigLandscapeMode::Whole {
                            texture,
                            water_color_texture,
                            water_settings,
                            edits,
                        } => {
                            *baked_shadow_scale_256 = next_baked_shadow_scale;
                            let bed = repainted_water_bed(
                                texture,
                                water.as_ref(),
                                water_settings,
                                sprite_mgr.scenery_objects.media.as_deref(),
                                mesh_tag,
                            );
                            *landscape = texture.map(|original| {
                                let tex = bed.as_ref().unwrap_or(original);
                                let mut texels =
                                    LandscapeTexels::new(tex, &mesh_tag.landscape_shading);
                                let mut whole_stain_random = LocalRandom::new(0);
                                match &sprite_mgr.projfx_log {
                                    Some(trace) => {
                                        for s in trace.stains_before(sim_tick) {
                                            apply_stain(
                                                sprite_mgr,
                                                &mut texels,
                                                (s.collection, s.sequence),
                                                s.point,
                                                s.random,
                                                s.mirror,
                                            );
                                        }
                                    }
                                    None => {
                                        for edit in edits {
                                            apply_landscape_edit(
                                                sprite_mgr,
                                                &mut texels,
                                                edit,
                                                &mut whole_stain_random,
                                            );
                                        }
                                    }
                                }
                                let overlays: Vec<ShadeOverlay<'_>> = new_shadows
                                    .iter()
                                    .map(|s| s.overlay_scaled(next_baked_shadow_scale))
                                    .chain(
                                        animating_shadow_overlays(model_instances).into_iter().map(
                                            |o| scale_darken_overlay(o, next_baked_shadow_scale),
                                        ),
                                    )
                                    .collect();
                                let rgba = texels.rgba(&overlays);
                                if let Some(water) = water.as_mut() {
                                    let map_rgba = resolve_water_map_rgba(
                                        water_color_texture,
                                        bed.as_ref(),
                                        original,
                                        &texels,
                                        &rgba,
                                        &mesh_tag.landscape_shading,
                                        &overlays,
                                    );
                                    water.set_landscape(queue, mesh_tag, &texels, &map_rgba);
                                }
                                let gpu_tex = terrain_ref.create_landscape_texture(
                                    device,
                                    queue,
                                    texels.width,
                                    texels.height,
                                    &rgba,
                                );
                                (texels, gpu_tex)
                            });
                        }
                    }
                },
            )
        };

        if !scene.frame.point_shadows.is_empty() && point_shadow_atlas.ensure_allocated(device) {
            terrain_renderer.attach_point_shadow_atlas(device, point_shadow_atlas);
        }
        if scene.frame.sun_shadow.is_some() && sun_shadow_map.ensure_allocated(device) {
            terrain_renderer.attach_sun_shadow_map(device, sun_shadow_map);
        }

        let myth2 = Myth2Gpu {
            device,
            queue,
            terrain_renderer: &*terrain_renderer,
            terrain_mesh,
            model_renderer,
            billboard_renderer,
            sprite_mgr,
            model_instances,
            model_meshes,
            category2_batch,
            reflection_batch,
            translucent_batch,
            reflection_edge,
            point_shadow_atlas,
            sun_shadow_map,
            fire_state,
            gtao: None,
        };

        let world_targets = match scene_scale {
            Some(scaled) => WorldTargets {
                color: scaled.color_view(),
                interface: scaled.interface_view(),
                depth: scaled.depth_view(),
                color_texture: Some(scaled.color_texture()),
            },
            None => targets.fallback,
        };

        let landscape_bg = landscape.as_ref().map(|(_, t)| &t.bind_group);
        after_prepare(
            &myth2,
            &scene,
            &world_targets,
            landscape_bg,
            water,
            fire,
            scene_scale,
        );

        if let Some(fire) = fire.as_mut() {
            fire.ensure_targets(
                device,
                queue,
                scene_size,
                world_targets.color_texture.map(wgpu::Texture::format),
            );
            fire.update(
                queue,
                mandrake_render::fire::FireUniforms::new(fire_time, camera.near, camera.far),
                &scene.fire_embers,
                &scene.fire_distortions,
            );
        }

        mandrake_render::GtaoPass::prepare_slot(
            gtao,
            device,
            queue,
            world_targets.depth,
            scene_size,
            default_target_format,
            camera,
            ao_config,
        );
        let myth2 = Myth2Gpu {
            gtao: gtao.as_ref(),
            ..myth2
        };

        if let Some(timer) = timer {
            timer.mark(encoder, crate::app::frame_budget::Mark::Start);
        }

        if let Some(m3_gpu) = m3_gpu.as_mut() {
            if let Some(timer) = timer {
                use crate::app::frame_budget::Mark;
                for m in [
                    Mark::Category2,
                    Mark::Media,
                    Mark::SoftEdgeMask,
                    Mark::Category4,
                    Mark::OpaqueModels,
                    Mark::DryLandscape,
                    Mark::Gtao,
                    Mark::SpriteOccluders,
                ] {
                    timer.mark(encoder, m);
                }
            }
            let water_time = sim_tick as f32 / 30.0 + animator_fraction as f32 / (65536.0 * 30.0);
            m3_gpu.prepare_frame(device, queue, camera, sim_tick, water_time);
            scene.encode_with_m3(&myth2, m3_gpu, encoder, &world_targets, fire.as_ref());
            if let Some(timer) = timer {
                timer.mark(encoder, crate::app::frame_budget::Mark::Sprites);
            }
        } else {
            scene.encode(
                &myth2,
                encoder,
                &world_targets,
                landscape_bg,
                water_enabled.then_some(water.as_ref()).flatten(),
                fire.as_ref(),
                passes,
                timer,
            );
        }

        if let Some(scaled) = scene_scale {
            scaled.blit(encoder, targets.dst_color);
        }

        let billboard_count = scene.frame.billboards.len();
        let region_view = scene.region_view;
        let view_region = scene.view_region;
        let mut billboards = scene.frame.billboards;
        billboards.clear();
        self.billboard_scratch = billboards;

        RigFrameOutput {
            region_view,
            view_region,
            billboard_count,
        }
    }

    pub(crate) fn view_region_version(&self) -> u64 {
        self.frame_caches.view_region_version
    }

    pub(crate) fn reset_landscape_for_rewind(
        &mut self,
        terrain_texture: Option<&TerrainTexture>,
        water_color_texture: Option<&TerrainTexture>,
        water_settings: Option<&mandrake_view::water::WaterSettings>,
        mesh_tag: &MeshTag,
    ) {
        let bed = repainted_water_bed(
            terrain_texture,
            self.water.as_ref(),
            water_settings,
            self.sprite_mgr.scenery_objects.media.as_deref(),
            mesh_tag,
        );
        if let Some(original) = terrain_texture {
            let tex = bed.as_ref().unwrap_or(original);
            let mut texels = LandscapeTexels::new(tex, &mesh_tag.landscape_shading);
            texels.prepare_stains();
            let scale = self.baked_shadow_scale_256;
            let overlays: Vec<ShadeOverlay<'_>> = self
                .static_shadows
                .iter()
                .map(|s| s.overlay_scaled(scale))
                .chain(
                    animating_shadow_overlays(&self.model_instances)
                        .into_iter()
                        .map(|o| scale_darken_overlay(o, scale)),
                )
                .collect();
            let rgba = texels.rgba_tracking(&overlays);
            if let Some(water) = self.water.as_mut() {
                let map_rgba = resolve_water_map_rgba(
                    water_color_texture,
                    bed.as_ref(),
                    original,
                    &texels,
                    &rgba,
                    &mesh_tag.landscape_shading,
                    &overlays,
                );
                water.set_landscape(&self.queue, mesh_tag, &texels, &map_rgba);
            }
            let texture = self.terrain_renderer.create_landscape_texture(
                &self.device,
                &self.queue,
                texels.width,
                texels.height,
                &rgba,
            );
            self.deferred_tiles =
                DeferredLandscapeTiles::from_mesh(mesh_tag, texels.width, texels.height);
            self.landscape = Some((texels, texture));
        }
        self.landscape_edits_applied = 0;
        self.stain_random = LocalRandom::new(0);
        self.moving_shadows.clear();
        self.scenery_shadow_rects.clear();
        self.static_shadow_grid.valid = false;
        self.invalidate_dynamic_caches_after_jump();
    }

    pub(crate) fn media_revision(&self) -> u64 {
        self.frame_caches.media_revision
    }

    pub(crate) fn note_static_ripples_updated(&mut self, local_time: i32) {
        self.scenery_ripples_time = Some(local_time);
        self.static_ripples_gen = self.static_ripples_gen.wrapping_add(1);
    }

    pub(crate) fn invalidate_static_scenery_cache(&mut self) {
        self.static_scenery_cache.invalidate();
    }

    pub(crate) fn invalidate_static_shadow_grid(&mut self) {
        self.static_shadow_grid.valid = false;
    }

    pub(crate) fn invalidate_dynamic_caches_after_jump(&mut self) {
        self.team_cache_tick = None;
        self.scenery_ripples_time = None;
        self.dynamic_scenery_cache = DynamicSceneryCache::default();
        self.static_scenery_cache.invalidate();
    }

    pub(crate) fn default_world_passes(
        clear: wgpu::Color,
        skip: crate::render_passes::PassSkips,
    ) -> WorldPasses {
        WorldPasses {
            rule: PassRule::Myth2,
            clear,
            skip,
        }
    }
}

pub(crate) fn resolve_water_map_rgba<'a>(
    water_color_texture: Option<&TerrainTexture>,
    bed: Option<&TerrainTexture>,
    original: &TerrainTexture,
    texels: &LandscapeTexels,
    rgba: &'a [u8],
    shading: &mandrake_tag::LandscapeShading,
    overlays: &[ShadeOverlay<'_>],
) -> std::borrow::Cow<'a, [u8]> {
    if let Some(wtex) = water_color_texture
        .filter(|wtex| (wtex.width, wtex.height) == (texels.width, texels.height))
    {
        let stock_texels = LandscapeTexels::new(wtex, shading);
        return std::borrow::Cow::Owned(stock_texels.rgba(overlays));
    }
    if bed.is_some() {
        return std::borrow::Cow::Owned(crate::water_bed::painted_rgba(
            rgba,
            texels,
            &original.color_index,
        ));
    }
    std::borrow::Cow::Borrowed(rgba)
}

fn repainted_water_bed(
    terrain_texture: Option<&TerrainTexture>,
    water: Option<&mandrake_render::water::WaterShading>,
    water_settings: Option<&mandrake_view::water::WaterSettings>,
    media: Option<&crate::media::MapMedia>,
    mesh_tag: &MeshTag,
) -> Option<TerrainTexture> {
    match (terrain_texture, water, water_settings, media) {
        (Some(tex), Some(_), Some(settings), Some(map)) if settings.river_bed => {
            crate::water_bed::repainted_texture(tex, mesh_tag, &map.coverage)
        }
        _ => None,
    }
}

struct LandscapeChangeContext<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    sprite_mgr: &'a ClientSpriteManager,
    model_instances: &'a [ModelInstance],
    static_shadows: &'a [ObjectShadow],
    landscape: &'a mut Option<(LandscapeTexels, LandscapeTexture)>,
    scenery_shadow_rects: &'a mut Vec<PixelRect>,
    landscape_upload: &'a mut LandscapeUpload,
    static_shadow_grid: &'a mut StaticShadowGridCache,
    overlay_diff_scratch: &'a mut OverlayDiffScratch,
    deferred_tiles: &'a mut DeferredLandscapeTiles,
    camera: &'a Camera,
    scene_size: (u32, u32),
    landscape_edits_applied: &'a mut usize,
    stain_random: &'a mut LocalRandom,
    moving_shadows: &'a mut Vec<ObjectShadow>,
    baked_shadow_scale_256: &'a mut u16,
}

pub(crate) fn shadows_equal_scaled(
    a: &[ObjectShadow],
    scale_a: u16,
    b: &[ObjectShadow],
    scale_b: u16,
) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.overlay_scaled(scale_a) == y.overlay_scaled(scale_b))
}

fn upload_landscape_changes(
    ctx: LandscapeChangeContext<'_>,
    landscape_edits: &[corpse::LandscapeEdit],
    moving_shadows: Vec<ObjectShadow>,
    next_baked_shadow_scale: u16,
    encoder: &mut wgpu::CommandEncoder,
) {
    let prev_scale = *ctx.baked_shadow_scale_256;
    let scale_changed = prev_scale != next_baked_shadow_scale;
    *ctx.baked_shadow_scale_256 = next_baked_shadow_scale;
    let shadows_changed = scale_changed
        || !shadows_equal_scaled(
            ctx.moving_shadows,
            prev_scale,
            &moving_shadows,
            next_baked_shadow_scale,
        );
    if let Some((texels, texture)) = ctx.landscape {
        let mut dirty = std::mem::take(ctx.scenery_shadow_rects);
        if scale_changed {
            ctx.static_shadow_grid.valid = false;
            let old_static: Vec<ShadeOverlay<'_>> = ctx
                .static_shadows
                .iter()
                .map(|s| s.overlay_scaled(prev_scale))
                .collect();
            let new_static: Vec<ShadeOverlay<'_>> = ctx
                .static_shadows
                .iter()
                .map(|s| s.overlay_scaled(next_baked_shadow_scale))
                .collect();
            changed_overlay_rects_into(
                &old_static,
                &new_static,
                texels.width,
                texels.height,
                ctx.overlay_diff_scratch,
                &mut dirty,
            );
        } else if !dirty.is_empty() {
            ctx.static_shadow_grid.valid = false;
        }
        for edit in &landscape_edits[*ctx.landscape_edits_applied..] {
            dirty.extend(apply_landscape_edit(
                ctx.sprite_mgr,
                texels,
                edit,
                ctx.stain_random,
            ));
        }
        *ctx.landscape_edits_applied = landscape_edits.len();
        let moving = if shadows_changed {
            let shown: Vec<ShadeOverlay<'_>> = ctx
                .moving_shadows
                .iter()
                .map(|s| s.overlay_scaled(prev_scale))
                .collect();
            let moving: Vec<ShadeOverlay<'_>> = moving_shadows
                .iter()
                .map(|s| s.overlay_scaled(next_baked_shadow_scale))
                .collect();
            changed_overlay_rects_into(
                &shown,
                &moving,
                texels.width,
                texels.height,
                ctx.overlay_diff_scratch,
                &mut dirty,
            );
            Some(moving)
        } else {
            None
        };
        dirty.extend(changed_animating_shadow_rects(
            ctx.model_instances,
            texels.width,
            texels.height,
        ));
        ctx.deferred_tiles
            .filter_dirty(&mut dirty, ctx.camera, ctx.scene_size);
        if !dirty.is_empty() {
            ctx.static_shadow_grid.ensure(
                ctx.static_shadows,
                texels.width,
                texels.height,
                next_baked_shadow_scale,
                false,
            );
            let mut dynamic_overlays = moving.unwrap_or_else(|| {
                moving_shadows
                    .iter()
                    .map(|s| s.overlay_scaled(next_baked_shadow_scale))
                    .collect()
            });
            dynamic_overlays.extend(
                animating_shadow_overlays(ctx.model_instances)
                    .into_iter()
                    .map(|o| scale_darken_overlay(o, next_baked_shadow_scale)),
            );
            ctx.landscape_upload.clear();
            texels.rebuild_regions_with_static(
                &mut dirty,
                &ctx.static_shadow_grid.grid,
                |i| ctx.static_shadows[i].overlay_scaled(next_baked_shadow_scale),
                &dynamic_overlays,
                |rect, write_rgba| {
                    ctx.landscape_upload
                        .add_with(rect, |dst, padded| write_rgba(dst, padded));
                },
            );
            ctx.landscape_upload
                .encode_into(ctx.device, ctx.queue, encoder, texture);
        }
        dirty.clear();
        *ctx.scenery_shadow_rects = dirty;
    }
    if shadows_changed {
        *ctx.moving_shadows = moving_shadows;
    }
}

fn should_rebuild_static_scenery(
    scenery_hd_dirty: bool,
    blocking: bool,
    streamer_enabled: bool,
    has_pending_scenery_hd: bool,
) -> bool {
    scenery_hd_dirty && (blocking || !streamer_enabled || !has_pending_scenery_hd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_rgba(rect: PixelRect, seed: u8) -> Vec<u8> {
        let len = rect.width as usize * rect.height as usize * 4;
        (0..len)
            .map(|i| seed.wrapping_add((i % 251) as u8))
            .collect()
    }

    #[test]
    fn landscape_upload_aligns_offsets_to_512_bytes() {
        let mut upload = LandscapeUpload::default();
        let rects = [
            PixelRect {
                x: 0,
                y: 0,
                width: 10,
                height: 3,
            },
            PixelRect {
                x: 16,
                y: 4,
                width: 64,
                height: 1,
            },
            PixelRect {
                x: 80,
                y: 8,
                width: 100,
                height: 5,
            },
            PixelRect {
                x: 200,
                y: 20,
                width: 1,
                height: 1,
            },
        ];
        let payloads: Vec<Vec<u8>> = rects
            .iter()
            .enumerate()
            .map(|(i, &r)| make_rgba(r, (i as u8 + 1) * 37))
            .collect();

        for (&rect, rgba) in rects.iter().zip(&payloads) {
            upload.add(rect, rgba);
        }

        assert_eq!(upload.copies.len(), rects.len());
        let mut expected_offset = 0usize;
        for (i, (&(rect, offset), rgba)) in upload.copies.iter().zip(&payloads).enumerate() {
            assert_eq!(rect, rects[i]);
            assert_eq!(offset % TEXTURE_COPY_OFFSET_ALIGNMENT as u64, 0);
            assert_eq!(offset as usize, expected_offset);

            let row = rect.width as usize * 4;
            let padded = LandscapeUpload::padded_row(rect);
            let base = offset as usize;
            for y in 0..rect.height as usize {
                let dst_row = base + y * padded;
                let src_row = y * row;
                assert_eq!(
                    &upload.bytes[dst_row..dst_row + row],
                    &rgba[src_row..src_row + row]
                );
                assert!(
                    upload.bytes[dst_row + row..dst_row + padded]
                        .iter()
                        .all(|&b| b == 0)
                );
            }

            let end = base + rect.height as usize * padded;
            expected_offset = end.next_multiple_of(TEXTURE_COPY_OFFSET_ALIGNMENT);
            if i + 1 < rects.len() {
                assert!(upload.bytes[end..expected_offset].iter().all(|&b| b == 0));
            }
        }
    }

    #[test]
    fn landscape_upload_clear_resets_offsets_and_skips_empty_rects() {
        let mut upload = LandscapeUpload::default();
        let rect = PixelRect {
            x: 2,
            y: 3,
            width: 10,
            height: 1,
        };
        let rgba = make_rgba(rect, 11);
        upload.add(rect, &rgba);
        upload.add(
            PixelRect {
                x: 0,
                y: 0,
                width: 0,
                height: 4,
            },
            &[],
        );
        upload.add(
            PixelRect {
                x: 0,
                y: 0,
                width: 4,
                height: 0,
            },
            &[],
        );
        upload.add(rect, &rgba);

        assert_eq!(upload.copies.len(), 2);
        assert_eq!(upload.copies[0].1, 0);
        assert_eq!(upload.copies[1].1, 512);

        upload.clear();
        assert!(upload.bytes.is_empty());
        assert!(upload.copies.is_empty());

        upload.add(rect, &rgba);
        upload.add(rect, &rgba);
        assert_eq!(upload.copies.len(), 2);
        assert_eq!(upload.copies[0].1, 0);
        assert_eq!(upload.copies[1].1, 512);
    }

    #[test]
    fn landscape_upload_add_with_matches_add_and_preserves_512_byte_alignment() {
        let rects = [
            PixelRect {
                x: 1,
                y: 2,
                width: 13,
                height: 4,
            },
            PixelRect {
                x: 20,
                y: 10,
                width: 65,
                height: 3,
            },
            PixelRect {
                x: 0,
                y: 0,
                width: 0,
                height: 5,
            },
            PixelRect {
                x: 40,
                y: 30,
                width: 1,
                height: 1,
            },
        ];
        let mut via_add = LandscapeUpload::default();
        let mut via_with = LandscapeUpload::default();
        for (i, &rect) in rects.iter().enumerate() {
            let rgba = make_rgba(rect, (i as u8 + 3) * 29);
            via_add.add(rect, &rgba);
            let row = rect.width as usize * 4;
            via_with.add_with(rect, |dst, padded| {
                for (y, line) in rgba.chunks_exact(row).enumerate() {
                    dst[y * padded..y * padded + row].copy_from_slice(line);
                }
            });
        }
        assert_eq!(via_add.copies, via_with.copies);
        assert_eq!(via_add.bytes, via_with.bytes);
        for &(_, offset) in &via_with.copies {
            assert_eq!(offset % TEXTURE_COPY_OFFSET_ALIGNMENT as u64, 0);
        }
    }

    fn synthetic_mesh(
        cell_w: u16,
        cell_h: u16,
        cells: Vec<mandrake_tag::mesh::Myth2Cell>,
    ) -> MeshTag {
        let tag = mandrake_common::FourCC::new(*b"test");
        MeshTag {
            mesh_id: tag,
            landscape_tag: tag,
            media_tag: mandrake_common::FourCC::new(*b"    "),
            submesh_w: cell_w / 32,
            submesh_h: cell_h / 32,
            cell_width: cell_w,
            cell_height: cell_h,
            total_cells: u32::from(cell_w) * u32::from(cell_h),
            mesh_offset: 0,
            mesh_size: 0,
            cells,
            palette_count: 0,
            palette_offset: 0,
            marker_count: 0,
            marker_offset: 0,
            palettes: Vec::new(),
            markers: Vec::new(),
            string_list_tag: None,
            overhead_tag: None,
            pregame_story_tag: None,
            postgame_tag: None,
            next_mesh_id: None,
            landscape_shading: mandrake_tag::LandscapeShading::default(),
            reverb: None,
        }
    }

    #[test]
    fn deferred_landscape_tiles_defers_offscreen_and_flushes_on_pan() {
        let cell_w = 160u16;
        let cell_h = 160u16;
        let tex_w = u32::from(cell_w) * 8;
        let tex_h = u32::from(cell_h) * 8;
        let mesh = synthetic_mesh(cell_w, cell_h, Vec::new());
        let mut tiles = DeferredLandscapeTiles::from_mesh(&mesh, tex_w, tex_h);
        let mut camera = Camera::new([50.0, 0.0, -50.0], 20.0, 0.0, 0.7);
        let size = (1280, 720);

        let near_rect = PixelRect {
            x: 240,
            y: 240,
            width: 16,
            height: 16,
        };
        let far_rect = PixelRect {
            x: 1100,
            y: 1100,
            width: 24,
            height: 20,
        };
        let mut dirty = vec![near_rect, far_rect];
        tiles.filter_dirty(&mut dirty, &camera, size);
        assert!(dirty.contains(&near_rect), "visible rect stays dirty");
        assert!(
            !dirty.iter().any(|r| r.x >= 1000 && r.y >= 1000),
            "far off-screen rect is deferred"
        );
        assert!(tiles.deferred_count > 0);

        camera.target = [-58.0, 0.0, 58.0];
        let mut flushed = Vec::new();
        tiles.filter_dirty(&mut flushed, &camera, size);
        assert_eq!(
            flushed,
            vec![far_rect],
            "deferred sub-rect flushes tightly when entering the frustum"
        );
        assert_eq!(tiles.deferred_count, 0);
    }

    #[test]
    fn deferred_landscape_tiles_matches_flipped_terrain_x() {
        let cell_w = 160u16;
        let cell_h = 224u16;
        let tex_w = u32::from(cell_w) * 8;
        let tex_h = u32::from(cell_h) * 8;
        let mut cells = vec![
            mandrake_tag::mesh::Myth2Cell::default();
            usize::from(cell_w) * usize::from(cell_h)
        ];
        for r in 0..usize::from(cell_h) {
            for c in 0..usize::from(cell_w) {
                let h = if c < 32 { 2048i16 } else { -1024i16 };
                cells[r * usize::from(cell_w) + c].physical_height = h;
                cells[r * usize::from(cell_w) + c].media_height = h;
            }
        }
        let mesh = synthetic_mesh(cell_w, cell_h, cells);
        let mut tiles = DeferredLandscapeTiles::from_mesh(&mesh, tex_w, tex_h);

        let half_w = f32::from(cell_w) * CELL_SIZE * 0.5;
        let half_d = f32::from(cell_h) * CELL_SIZE * 0.5;
        for (tx, ty) in [(0u32, 0u32), (19, 0), (0, 27), (19, 27), (5, 13)] {
            let aabb = tiles.aabbs[(ty * tiles.tiles_x + tx) as usize];
            assert!(aabb[0] < aabb[1] && aabb[2] < aabb[3] && aabb[4] < aabb[5]);
            let px0 = tx * DEFERRED_TILE_SIZE;
            let px1 = (px0 + DEFERRED_TILE_SIZE).min(tex_w);
            let py0 = ty * DEFERRED_TILE_SIZE;
            let py1 = (py0 + DEFERRED_TILE_SIZE).min(tex_h);
            for (px, py) in [(px0, py0), (px1, py0), (px0, py1), (px1, py1)] {
                let col = px as f32 / 8.0;
                let row = py as f32 / 8.0;
                let rx = half_w - col * CELL_SIZE;
                let rz = row * CELL_SIZE - half_d;
                assert!(
                    rx >= aabb[0] && rx <= aabb[1],
                    "tile ({tx},{ty}) X bounds {:?} missing render x {rx} (col {col})",
                    &aabb[0..2]
                );
                assert!(
                    rz >= aabb[4] && rz <= aabb[5],
                    "tile ({tx},{ty}) Z bounds {:?} missing render z {rz} (row {row})",
                    &aabb[4..6]
                );
            }
        }

        let size = (1280, 720);
        let low_px = PixelRect {
            x: 80,
            y: 880,
            width: 16,
            height: 16,
        };
        let high_px = PixelRect {
            x: 1184,
            y: 880,
            width: 16,
            height: 16,
        };

        let mut camera = Camera::new([70.0, 4.0, 0.0], 20.0, 0.0, 0.7);
        let mut dirty = vec![low_px, high_px];
        tiles.filter_dirty(&mut dirty, &camera, size);
        assert_eq!(dirty, vec![low_px], "low-px tile (+x) must stay visible");
        assert_eq!(
            tiles.deferred_count, 1,
            "high-px tile (-x) must be deferred"
        );

        camera.target = [-68.0, -2.0, 0.0];
        let mut dirty = vec![low_px];
        tiles.filter_dirty(&mut dirty, &camera, size);
        assert_eq!(dirty, vec![high_px], "high-px tile (-x) must flush on pan");
        assert_eq!(tiles.deferred_count, 1, "low-px tile (+x) must now defer");

        camera.target = [70.0, 4.0, 0.0];
        let mut discard = Vec::new();
        tiles.filter_dirty(&mut discard, &camera, size);
        assert_eq!(tiles.deferred_count, 0);

        let wide_offscreen = PixelRect {
            x: 1088,
            y: 896,
            width: 192,
            height: 64,
        };
        let mut dirty = vec![wide_offscreen];
        tiles.filter_dirty(&mut dirty, &camera, size);
        assert!(dirty.is_empty());
        assert_eq!(tiles.deferred_count, 3);

        camera.target = [-68.0, -2.0, 0.0];
        let mut flushed = Vec::new();
        tiles.filter_dirty(&mut flushed, &camera, size);
        assert_eq!(
            flushed,
            vec![wide_offscreen],
            "contiguous flushed tiles coalesce into one horizontal strip"
        );
        assert_eq!(tiles.deferred_count, 0);
    }

    #[test]
    fn static_scenery_rebuild_coalesces_until_pending_scenery_hd_completes() {
        assert!(!should_rebuild_static_scenery(false, false, true, false));
        assert!(!should_rebuild_static_scenery(true, false, true, true));
        assert!(should_rebuild_static_scenery(true, false, true, false));
        assert!(should_rebuild_static_scenery(true, true, true, true));
        assert!(should_rebuild_static_scenery(true, false, false, true));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn try_new_returns_none_immediately_when_progress_is_cancelled() {
        let Some((device, queue)) = crate::tests::test_gpu() else {
            return;
        };
        let progress = crate::startup::LoadProgress::default();
        progress.cancel();
        let archive = TagArchive::from_tfl_tags("empty", Vec::new());
        let mesh = synthetic_mesh(4, 4, vec![Default::default(); 16]);
        let connectors = MeshConnectorList::default();
        let sim = Simulation::new(0);
        let rig = Myth2RenderRig::try_new(
            device,
            queue,
            RigBuildSpec {
                output_size: (64, 64),
                scene_format: wgpu::TextureFormat::Rgba8UnormSrgb,
                interface_format: wgpu::TextureFormat::Rgba8Unorm,
                resolution_scale: 1.0,
                reflection_soft_edge: false,
                fire_enhanced: false,
                ao_config: mandrake_render::GtaoConfig::default(),
                sun_shadow_strength: None,
                water: None,
                terrain_texture: None,
                water_color_texture: None,
                landscape_detail: None,
                detail_textures: false,
                detail_packs: &[],
                hd_sprites: false,
                hd_sprite_packs: &[],
                async_streaming: false,
                stream_budget_mb: 4.0,
                archive: &archive,
                large_archive: None,
                mesh_tag: &mesh,
                connectors: &connectors,
                interface_collection: None,
                interface_colors: None,
                scenery_objects: scenery::SceneryObjects::default(),
                sim: &sim,
                camera_eye: [0.0, 10.0, 0.0],
                mode: RigBuildMode::Incremental,
                progress: Some(&progress),
                m3_map: None,
            },
            None,
        );
        assert!(rig.is_none(), "cancelled RigBuildSpec must return None");
    }
}
