use std::collections::{HashMap, HashSet};
use std::path::Path;

use mandrake_common::FourCC;
use mandrake_m3_render::{
    M3_BILLBOARD_FLAG_PREMULT_ADDITIVE, M3BoneEffectTag, M3DetailRenderer, M3InstanceBuffer,
    M3InstancedBatch, M3LocalBounds, M3ModelRenderer, M3ModelUniforms, M3ShadowMapRenderer,
    M3StaticSkmd, M3WaterRenderer, TxstBindGroupCache, decode_txst_m3_spri_rgba_at,
    load_m3_mesh_envmap_rgba, load_static_skmd_cached, tag_data,
};
use mandrake_render::{
    BillboardRenderer, LandscapeTexture, PointLight, RenderPipelineConfig, SceneUniforms,
    TerrainMesh, TerrainRenderer, TextureAtlas, create_atlas_from_images_with_offsets,
};
use mandrake_tag::m3::{
    GlliTag, GrspTag, LoliTag, M3_MARKER_TYPE_LOCAL_PROJ_GROUP, M3_MARKER_TYPE_PROJECTILE,
    M3EditableMesh, M3MeshTag, M3MonsterVisuals, M3ProjectileTag, M3SceneryTag, M3UnitTag, SpriTag,
    TxstTag, m3_ballistic_plugin,
};
use mandrake_tag::media::MediaDefinition;
use mandrake_tag::mesh::{MarkerPaletteEntry, MeshFog};
use mandrake_tag::{ObjectDefinition, TagArchive};
use mandrake_view::billboard::BillboardInstance;
use mandrake_view::landscape::PixelRect;
use mandrake_view::m3::{
    M3GlobalLight, M3LocalLightParams, M3WaterParams, M3WaterTexture, build_m3_detail_map,
    build_m3_landscape_rgba, build_m3_terrain_lightmap_rgba, extract_m3_water_textures,
    m3_bone_matrix_yup, m3_mat4_mul, m3_model_matrix_angles, scatter_grsp_slot,
};
use mandrake_view::media::{MediaSurface, MediaWobble};
use tracing::warn;

use crate::camera::EditorCamera;
use crate::m2_target::Myth2TargetContext;
use crate::mesh_edit::AxisMode;
use crate::overlays::{
    BrushCursorOverlay, GridOverlayKind, MarkerDisplayMode, MarkerOverlayInput, OverlayGpuRenderer,
    OverlayMeshBuffer, ViewportDisplayOptions, build_brush_cursor_lines,
    build_grid_wireframe_lines, build_marker_overlay_lines, build_selected_cells_overlay,
    build_selected_markers_overlay, build_terrain_type_triangles,
};

const MARKER_FLAG_INVISIBLE: u32 = 0x0001;
const SCENERY_FLAG_RANDOM_FACING: u32 = 0x0002;
const MAX_EDITOR_GRSP_INSTANCES: usize = 24_000;

pub const BALLISTIC_SKMD_SOUND: FourCC = FourCC(*b"soso");
pub const BALLISTIC_SKMD_OBSERVER: FourCC = FourCC(*b"obse");
pub const BALLISTIC_SKMD_PROJECTILE: FourCC = FourCC(*b"topm");
pub const BALLISTIC_SKMD_LPGR: FourCC = FourCC(*b"tolm");

pub fn resolve_helper_skmd_id(marker_type: i16) -> Option<FourCC> {
    match marker_type {
        MarkerPaletteEntry::TYPE_SOUND => Some(BALLISTIC_SKMD_SOUND),
        MarkerPaletteEntry::TYPE_OBSERVER => Some(BALLISTIC_SKMD_OBSERVER),
        M3_MARKER_TYPE_PROJECTILE => Some(BALLISTIC_SKMD_PROJECTILE),
        M3_MARKER_TYPE_LOCAL_PROJ_GROUP => Some(BALLISTIC_SKMD_LPGR),
        _ => None,
    }
}

pub fn load_ballistic_helper_archive(game_dir: &Path) -> Option<TagArchive> {
    let info = m3_ballistic_plugin(game_dir)?;
    let vfs = mandrake_common::game_vfs();
    TagArchive::open_lazy(vfs, &info.path.to_string_lossy()).ok()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SceneStats {
    pub cell_width: u16,
    pub cell_height: u16,
    pub total_markers: usize,
    pub unit_markers: usize,
    pub scenery_markers: usize,
    pub other_markers: usize,
    pub local_lights: usize,
    pub grsp_instances: usize,
    pub m2_unit_sprites: usize,
    pub has_water: bool,
    pub has_colormap: bool,
    pub ballistic_helpers_loaded: bool,
}

#[derive(Clone, Copy, Debug)]
enum MarkerRollSource {
    Zero,
    SceneryTypeData,
    MarkerRoll,
}

#[derive(Clone, Copy, Debug)]
struct PlacedAttachment {
    skmd_idx: usize,
    part_idx: usize,
    local_bone_yup: [[f32; 4]; 4],
    world_matrix: [[f32; 4]; 4],
}

#[derive(Clone, Copy, Debug)]
struct PlacedLightAttachment {
    loli_id: FourCC,
    local_pos: [f32; 3],
    params: Option<(f32, [f32; 4])>,
}

#[derive(Clone, Debug)]
struct PlacedEditorMarker {
    marker_type: i16,
    difficulty_flags: i16,
    invisible: bool,
    world_pos: [f32; 3],
    model_matrix: [[f32; 4]; 4],
    obj_scale: f32,
    uses_pitch: bool,
    roll_source: MarkerRollSource,
    skmd_idx: Option<usize>,
    part_idx: usize,
    is_helper_model: bool,
    local_bounds: Option<M3LocalBounds>,
    attachments: Vec<PlacedAttachment>,
    light_attachments: Vec<PlacedLightAttachment>,
}

struct BallisticGrsp {
    atlas: TextureAtlas,
    instance_buffer: wgpu::Buffer,
    instance_count: u32,
    shard_runs: Vec<(u32, std::ops::Range<u32>)>,
}

struct M2UnitBillboards {
    atlas: Option<TextureAtlas>,
    instance_buffer: Option<wgpu::Buffer>,
    instance_count: u32,
    shard_runs: Vec<(u32, std::ops::Range<u32>)>,
    fallback_labels: Vec<([f32; 3], String)>,
}

impl M2UnitBillboards {
    fn build(
        mesh: &M3MeshTag,
        m2_ctx: &mut Myth2TargetContext,
        m3_archive: Option<&TagArchive>,
        native_m2_units: bool,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        billboard_renderer: &BillboardRenderer,
    ) -> Self {
        let unit_palettes: Vec<&MarkerPaletteEntry> = mesh
            .mesh
            .palettes
            .iter()
            .filter(|p| p.marker_type == MarkerPaletteEntry::TYPE_UNIT)
            .collect();

        let mut images: Vec<image::RgbaImage> = Vec::new();
        let mut offsets: Vec<(i16, i16)> = Vec::new();
        let mut world_sizes: Vec<[f32; 2]> = Vec::new();
        let mut sprite_slot_by_m2_tag: HashMap<FourCC, Option<usize>> = HashMap::new();

        let resolved_palettes: Vec<(FourCC, Option<usize>)> = unit_palettes
            .iter()
            .map(|pal| {
                let mapping = mandrake_m3_in_m2::map_m3_unit_to_m2_optional(
                    pal.tag_id,
                    m2_ctx.archive(),
                    m3_archive,
                    native_m2_units,
                );
                let slot = *sprite_slot_by_m2_tag
                    .entry(mapping.m2_tag)
                    .or_insert_with(|| {
                        let decoded = m2_ctx.decode_unit_sprite(mapping.m2_tag)?;
                        let img = image::RgbaImage::from_raw(
                            decoded.width,
                            decoded.height,
                            decoded.rgba.clone(),
                        )?;
                        let idx = images.len();
                        images.push(img);
                        offsets.push((decoded.offset_x, decoded.offset_y));
                        world_sizes.push(decoded.world_size);
                        Some(idx)
                    });
                (mapping.m2_tag, slot)
            })
            .collect();

        let atlas = (!images.is_empty()).then(|| {
            create_atlas_from_images_with_offsets(
                device,
                queue,
                &billboard_renderer.texture_bind_group_layout,
                &images,
                &offsets,
            )
        });

        let half_w = f32::from(mesh.mesh.cell_width) * 0.5;
        let half_d = f32::from(mesh.mesh.cell_height) * 0.5;
        let mut instances: Vec<BillboardInstance> = Vec::new();
        let mut fallback_labels: Vec<([f32; 3], String)> = Vec::new();

        for marker in &mesh.mesh.markers {
            if marker.marker_type != MarkerPaletteEntry::TYPE_UNIT {
                continue;
            }
            let Ok(pidx) = usize::try_from(marker.palette_index) else {
                continue;
            };
            let Some(&(m2_tag, slot)) = resolved_palettes.get(pidx) else {
                continue;
            };
            let col = marker.x as f32 / 512.0;
            let row = marker.y as f32 / 512.0;
            let ground_y = mesh.mesh.terrain_height_at(col, row);
            let raw_y = marker.z as f32 / 512.0;
            let wy = if (raw_y - ground_y) > 0.5 {
                raw_y
            } else {
                ground_y
            };
            let pos = [half_w - col, wy, row - half_d];
            let invisible = (marker.flags & MARKER_FLAG_INVISIBLE) != 0;

            if let (Some(atlas_ref), Some(img_idx)) = (atlas.as_ref(), slot)
                && let Some(mut inst) = atlas_ref.create_instance_with_world_size(
                    img_idx,
                    pos,
                    world_sizes[img_idx],
                    false,
                )
            {
                if invisible {
                    inst.tint = [0.75, 0.85, 1.0, 0.55];
                }
                instances.push(inst);
            } else {
                fallback_labels.push(([pos[0], pos[1] + 0.35, pos[2]], format!("[{m2_tag}]")));
            }
        }

        let instance_count = instances.len() as u32;
        let shard_runs = group_atlas_shard_runs(&instances);
        let instance_buffer = (!instances.is_empty())
            .then(|| BillboardRenderer::create_instance_buffer(device, &instances));

        Self {
            atlas,
            instance_buffer,
            instance_count,
            shard_runs,
            fallback_labels,
        }
    }
}

fn build_grsp_instance(
    position: [f32; 3],
    size: [f32; 2],
    anchor: [f32; 2],
    tint: [f32; 4],
    frame: &mandrake_view::billboard::AtlasFrame,
) -> BillboardInstance {
    let mut inst = BillboardInstance::new(position, size, frame.uv_min, frame.uv_max);
    inst.tint = tint;
    inst.anchor = anchor;
    inst.flags = M3_BILLBOARD_FLAG_PREMULT_ADDITIVE;
    inst.with_layer(frame.layer).with_atlas_shard(frame.shard)
}

fn group_atlas_shard_runs(instances: &[BillboardInstance]) -> Vec<(u32, std::ops::Range<u32>)> {
    let mut runs: Vec<(u32, std::ops::Range<u32>)> = Vec::new();
    for (idx, inst) in instances.iter().enumerate() {
        let shard = inst.atlas_shard();
        let i = idx as u32;
        match runs.last_mut() {
            Some((last_shard, range)) if *last_shard == shard && range.end == i => {
                range.end = i + 1;
            }
            _ => runs.push((shard, i..i + 1)),
        }
    }
    runs
}

impl BallisticGrsp {
    fn build(
        archive: &TagArchive,
        mesh: &M3MeshTag,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        billboard_renderer: &BillboardRenderer,
    ) -> Option<Self> {
        let grsp_id = mesh.ground_sprites_tag?;
        let raw = tag_data(archive, b"grsp", grsp_id)?;
        let grsp = GrspTag::from_bytes(&raw).ok()?;

        let mut images = Vec::new();
        let mut offsets = Vec::new();
        let mut slot_meta = Vec::new();

        for (slot_idx, slot) in grsp.slots.iter().enumerate() {
            if slot.density == 0 || slot.mask_jfif.is_empty() {
                continue;
            }
            let Some(tag_id) = slot.sprite_or_model_tag else {
                continue;
            };
            let Some(spri_raw) = tag_data(archive, b"spri", tag_id) else {
                continue;
            };
            let Ok(spri) = SpriTag::from_bytes(&spri_raw) else {
                continue;
            };
            let Some(layer) = spri.layers.first() else {
                continue;
            };
            let Some(txst_id) = layer.texture_stack else {
                continue;
            };
            let Some((w, h, rgba)) = decode_txst_m3_spri_rgba_at(
                archive,
                txst_id,
                layer.stack_index as usize,
                layer.texture_index as usize,
            ) else {
                continue;
            };
            let Some(img) = image::RgbaImage::from_raw(w, h, rgba) else {
                continue;
            };
            let min_x = layer
                .quad_xy
                .iter()
                .map(|p| p[0])
                .fold(f32::INFINITY, f32::min);
            let max_x = layer
                .quad_xy
                .iter()
                .map(|p| p[0])
                .fold(f32::NEG_INFINITY, f32::max);
            let min_y = layer
                .quad_xy
                .iter()
                .map(|p| p[1])
                .fold(f32::INFINITY, f32::min);
            let max_y = layer
                .quad_xy
                .iter()
                .map(|p| p[1])
                .fold(f32::NEG_INFINITY, f32::max);
            let base_w = (max_x - min_x).abs().max(0.05);
            let base_h = (max_y - min_y).abs().max(0.05);
            let anchor_x = (-min_x / base_w).clamp(0.0, 1.0);
            let anchor_y = (-min_y / base_h).clamp(0.0, 1.0);
            let (tint, anim_scale) = if let Some(anim) = spri.animations.first() {
                (
                    anim.colors.first().copied().unwrap_or([1.0; 4]),
                    anim.scales.first().copied().unwrap_or(1.0).max(0.05),
                )
            } else {
                ([1.0; 4], 1.0)
            };

            let img_idx = images.len();
            images.push(img);
            offsets.push(((w / 2) as i16, h as i16));
            slot_meta.push((
                slot_idx,
                slot,
                img_idx,
                base_w,
                base_h,
                [anchor_x, anchor_y],
                tint,
                anim_scale,
            ));
        }

        if images.is_empty() || slot_meta.is_empty() {
            return None;
        }

        let atlas = create_atlas_from_images_with_offsets(
            device,
            queue,
            &billboard_renderer.texture_bind_group_layout,
            &images,
            &offsets,
        );

        let per_slot_cap = (MAX_EDITOR_GRSP_INSTANCES / slot_meta.len()).max(1);
        let half_w = f32::from(mesh.mesh.cell_width) * 0.5;
        let half_d = f32::from(mesh.mesh.cell_height) * 0.5;
        let mut instances = Vec::new();

        for (slot_idx, slot, img_idx, base_w, base_h, anchor, tint, anim_scale) in slot_meta {
            let Some(frame) = atlas.frame(img_idx) else {
                continue;
            };
            let placements = scatter_grsp_slot(&mesh.mesh, slot, slot_idx as u32, per_slot_cap);
            for p in placements {
                let wx = half_w - p.x;
                let wz = p.z - half_d;
                let wy = mesh.mesh.terrain_height_at(p.x, p.z);
                let s = p.scale * anim_scale;
                instances.push(build_grsp_instance(
                    [wx, wy, wz],
                    [base_w * s, base_h * s],
                    anchor,
                    tint,
                    frame,
                ));
            }
        }

        if instances.is_empty() {
            return None;
        }

        let instance_count = instances.len() as u32;
        let shard_runs = group_atlas_shard_runs(&instances);
        let instance_buffer = BillboardRenderer::create_instance_buffer(device, &instances);
        Some(Self {
            atlas,
            instance_buffer,
            instance_count,
            shard_runs,
        })
    }
}

type SkmdCacheKey = (FourCC, Option<[u8; 3]>, Option<[u8; 3]>);

fn object_scale_for(archive: &TagArchive, object_tag: Option<FourCC>) -> f32 {
    let Some(id) = object_tag else {
        return 1.0;
    };
    let Some(raw) = tag_data(archive, b"obje", id) else {
        return 1.0;
    };
    let Ok(obje) = ObjectDefinition::from_bytes(id, &raw) else {
        return 1.0;
    };
    if obje.scale == 0 {
        1.0
    } else {
        f32::from(obje.scale) / 256.0
    }
}

fn transform_point(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
        m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
        m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
    ]
}

fn attached_child_local_matrix(
    bone_zup: [[f32; 4]; 4],
    parent_scale: f32,
    child_scale: f32,
) -> [[f32; 4]; 4] {
    let rel_scale = if child_scale > 1e-6 {
        parent_scale / child_scale
    } else {
        parent_scale
    };
    m3_bone_matrix_yup(bone_zup, parent_scale, rel_scale)
}

fn marker_world_transform(
    marker: &mandrake_tag::mesh::MarkerEntry,
    half_w: f32,
    half_d: f32,
    obj_scale: f32,
    uses_pitch: bool,
    roll_source: MarkerRollSource,
) -> ([f32; 3], [[f32; 4]; 4]) {
    let col = marker.x as f32 / 512.0;
    let row = marker.y as f32 / 512.0;
    let world_pos = [half_w - col, marker.z as f32 / 512.0, row - half_d];
    let pitch = if uses_pitch { marker.pitch } else { 0 };
    let roll = match roll_source {
        MarkerRollSource::Zero => 0,
        MarkerRollSource::SceneryTypeData => {
            i16::from_be_bytes([marker.type_data[0x14], marker.type_data[0x15]])
        }
        MarkerRollSource::MarkerRoll => marker.roll,
    };
    let model_matrix = m3_model_matrix_angles(world_pos, marker.yaw as u16, pitch, roll, obj_scale);
    (world_pos, model_matrix)
}

fn resolve_batches<'a>(
    skmd_cache: &'a [M3StaticSkmd],
    specs: &[BatchSpec],
) -> Vec<M3InstancedBatch<'a>> {
    let mut out = Vec::with_capacity(specs.len());
    for spec in specs {
        if let Some(skmd) = skmd_cache.get(spec.skmd_idx)
            && let Some(part) = skmd.parts.get(spec.part_idx)
        {
            out.push(M3InstancedBatch {
                part: &part.gpu,
                vertex_buffer: &part.vertex_buffer,
                vertex_offset: 0,
                instances: spec.start..spec.end,
            });
        }
    }
    out
}

fn collect_local_lights_from_markers(placed_markers: &[PlacedEditorMarker]) -> Vec<PointLight> {
    let mut lights = Vec::new();
    for marker in placed_markers {
        if marker.invisible {
            continue;
        }
        for att in &marker.light_attachments {
            if let Some((radius_cells, color)) = att.params {
                let pos = transform_point(&marker.model_matrix, att.local_pos);
                lights.push(PointLight {
                    pos: [pos[0], pos[1], pos[2], radius_cells],
                    color,
                });
            }
        }
    }
    lights
}

#[derive(Clone, Copy)]
struct ModelDrawEntry {
    skmd_idx: usize,
    part_idx: usize,
    uniforms: M3ModelUniforms,
}

#[derive(Clone, Copy)]
struct BatchSpec {
    skmd_idx: usize,
    part_idx: usize,
    start: u32,
    end: u32,
}

fn pack_batches(
    entries: &mut [ModelDrawEntry],
    uniforms_out: &mut Vec<M3ModelUniforms>,
    specs_out: &mut Vec<BatchSpec>,
) {
    entries.sort_by_key(|e| (e.skmd_idx, e.part_idx));
    for entry in entries.iter() {
        let idx = uniforms_out.len() as u32;
        uniforms_out.push(entry.uniforms);
        if let Some(last) = specs_out.last_mut()
            && last.skmd_idx == entry.skmd_idx
            && last.part_idx == entry.part_idx
            && last.end == idx
        {
            last.end = idx + 1;
        } else {
            specs_out.push(BatchSpec {
                skmd_idx: entry.skmd_idx,
                part_idx: entry.part_idx,
                start: idx,
                end: idx + 1,
            });
        }
    }
}

pub struct BallisticMeshScene {
    mesh: M3MeshTag,
    light: M3GlobalLight,
    fog: MeshFog,
    clear_color: wgpu::Color,
    overlay_config: RenderPipelineConfig,
    medi_surface: Option<MediaSurface>,
    water_assets: Option<(M3WaterParams, [Option<M3WaterTexture>; 4])>,
    terrain_renderer: TerrainRenderer,
    detail_renderer: M3DetailRenderer,
    untextured_detail_renderer: M3DetailRenderer,
    model_renderer: M3ModelRenderer,
    shadow_map: M3ShadowMapRenderer,
    water: Option<M3WaterRenderer>,
    billboard_renderer: BillboardRenderer,
    grsp: Option<BallisticGrsp>,
    m2_target_mode: bool,
    m2_unit_billboards: Option<M2UnitBillboards>,
    overlay_renderer: OverlayGpuRenderer,
    terrain_mesh: TerrainMesh,
    lowered_terrain_vb: Option<wgpu::Buffer>,
    landscape_tex: Option<LandscapeTexture>,
    untextured_tex: LandscapeTexture,
    skmd_cache: Vec<M3StaticSkmd>,
    placed_markers: Vec<PlacedEditorMarker>,
    local_lights: Vec<PointLight>,
    opaque_instance_buffer: M3InstanceBuffer,
    translucent_instance_buffer: M3InstanceBuffer,
    opaque_specs: Vec<BatchSpec>,
    translucent_specs: Vec<BatchSpec>,
    marker_revision: u64,
    cached_instance_key: Option<(u64, MarkerDisplayMode, bool)>,
    instance_upload_count: u64,
    skmd_rebuild_count: u64,
    render_grid_buf: OverlayMeshBuffer,
    physics_grid_buf: OverlayMeshBuffer,
    media_grid_buf: OverlayMeshBuffer,
    terrain_type_buf: OverlayMeshBuffer,
    render_grid_dirty: bool,
    physics_grid_dirty: bool,
    media_grid_dirty: bool,
    terrain_type_dirty: bool,
    grid_overlay_upload_count: u64,
    marker_overlay_buf: OverlayMeshBuffer,
    editor_overlay_tris_buf: OverlayMeshBuffer,
    editor_overlay_lines_buf: OverlayMeshBuffer,
    cached_marker_mode: Option<MarkerDisplayMode>,
    stats: SceneStats,
}

impl BallisticMeshScene {
    pub fn build(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        archive: &TagArchive,
        mut mesh: M3MeshTag,
        mesh_id: FourCC,
        ballistic_helper: Option<&TagArchive>,
    ) -> Self {
        mesh.mesh.mesh_id = mesh_id;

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

        let light = mesh
            .global_lighting_tag
            .and_then(|id| tag_data(archive, b"glli", id))
            .and_then(|d| GlliTag::from_bytes(&d).ok())
            .map(|g| M3GlobalLight::from_glli(&g))
            .unwrap_or_default();

        let terrain_renderer = TerrainRenderer::new(device, queue, &scene_config);
        let mut model_renderer = M3ModelRenderer::new(
            device,
            queue,
            &terrain_renderer.uniform_bind_group_layout,
            &scene_config,
        );
        let billboard_renderer = BillboardRenderer::new(device, queue, &overlay_config);
        let overlay_renderer = OverlayGpuRenderer::new(
            device,
            &terrain_renderer.uniform_bind_group_layout,
            wgpu::TextureFormat::Rgba8Unorm,
            Some(wgpu::TextureFormat::Depth32Float),
        );

        let medi_def = mesh.media_tag.and_then(|id| {
            let raw = tag_data(archive, b"medi", id)?;
            let def = MediaDefinition::from_bytes(id, &raw).ok()?;
            let surface = MediaSurface {
                mesh_flags: 0,
                wobble: MediaWobble::from_media_bytes(&raw),
            };
            let water_params = M3WaterParams::from_medi_bytes(&raw).unwrap_or_default();
            Some((def, surface, water_params))
        });

        let medi_surface = medi_def.as_ref().map(|(_, s, _)| *s);
        let water_assets = medi_def.as_ref().and_then(|(def, _, water_params)| {
            let txst_id = def.collection_reference?;
            let data = tag_data(archive, b"txst", txst_id)?;
            let txst = TxstTag::from_bytes(&data).ok()?;
            let textures = extract_m3_water_textures(&txst);
            textures[0].as_ref()?;
            Some((*water_params, textures))
        });

        let terrain_mesh = TerrainMesh::from_mesh_tag(device, &mesh.mesh, 1.0, medi_surface, None);

        let water = if terrain_mesh.num_media_indices > 0 {
            water_assets.as_ref().map(|(water_params, textures)| {
                M3WaterRenderer::new(
                    device,
                    queue,
                    &terrain_renderer.uniform_bind_group_layout,
                    &overlay_config,
                    &mesh.mesh,
                    &light,
                    water_params,
                    textures,
                )
            })
        } else {
            None
        };

        let lowered_terrain_vb =
            if water.is_some() || M3WaterRenderer::mesh_has_render_height_offsets(&mesh.mesh) {
                Some(M3WaterRenderer::create_lowered_terrain_buffer(
                    device,
                    &terrain_mesh,
                    &mesh.mesh,
                ))
            } else {
                None
            };

        let terrain_txst = mesh
            .terrain_txst
            .and_then(|id| tag_data(archive, b"txst", id))
            .and_then(|d| TxstTag::from_bytes(&d).ok());
        let landscape_rgba = terrain_txst
            .as_ref()
            .and_then(|txst| build_m3_landscape_rgba(&mesh.mesh, txst, None));
        let landscape_tex = landscape_rgba.as_ref().map(|(w, h, rgba)| {
            terrain_renderer.create_landscape_texture(device, queue, *w, *h, rgba)
        });
        if mesh.terrain_txst.is_some() && landscape_tex.is_none() {
            warn!(
                "Ballistic viewport: failed to decode terrain txst {:?}",
                mesh.terrain_txst
            );
        }
        let untextured_tex =
            terrain_renderer.create_landscape_texture(device, queue, 1, 1, &[214, 214, 218, 255]);

        let detail_data = terrain_txst.as_ref().and_then(|t_txst| {
            let detail_id = mesh.detail_txst?;
            let d_bytes = tag_data(archive, b"txst", detail_id)?;
            let d_txst = TxstTag::from_bytes(&d_bytes).ok()?;
            build_m3_detail_map(&mesh.mesh, t_txst, &d_txst)
        });
        let (lm_w, lm_h, lm_rgba) = build_m3_terrain_lightmap_rgba(&mesh.mesh, &light);
        let detail_renderer = M3DetailRenderer::new(
            device,
            queue,
            &terrain_renderer,
            detail_data.as_ref(),
            (lm_w, lm_h, &lm_rgba),
        );
        let untextured_detail_renderer = M3DetailRenderer::new(
            device,
            queue,
            &terrain_renderer,
            None,
            (lm_w, lm_h, &lm_rgba),
        );

        model_renderer.update_light(queue, &light);
        if let Some((ew, eh, ergba)) = load_m3_mesh_envmap_rgba(archive, mesh_id) {
            model_renderer.set_envmap(device, queue, ew, eh, &ergba);
        }

        let shadow_map = M3ShadowMapRenderer::new(
            device,
            &terrain_renderer.uniform_bind_group_layout,
            &model_renderer,
            &scene_config,
        );

        let grsp = BallisticGrsp::build(archive, &mesh, device, queue, &billboard_renderer);

        let (
            skmd_cache,
            placed_markers,
            local_lights,
            unit_markers,
            scenery_markers,
            other_markers,
            ballistic_helpers_loaded,
        ) = collect_editor_markers(
            archive,
            ballistic_helper,
            &mesh,
            device,
            queue,
            &model_renderer,
        );

        let render_grid_buf = OverlayMeshBuffer::new(device, "Ballistic Render Grid Buffer");
        let physics_grid_buf = OverlayMeshBuffer::new(device, "Ballistic Physics Grid Buffer");
        let media_grid_buf = OverlayMeshBuffer::new(device, "Ballistic Media Grid Buffer");
        let terrain_type_buf =
            OverlayMeshBuffer::new(device, "Ballistic Terrain Type Overlay Buffer");
        let marker_overlay_buf = OverlayMeshBuffer::new(device, "Ballistic Marker Overlay Buffer");
        let editor_overlay_tris_buf =
            OverlayMeshBuffer::new(device, "Ballistic Editor Overlay Triangles");
        let editor_overlay_lines_buf =
            OverlayMeshBuffer::new(device, "Ballistic Editor Overlay Lines");

        let clear_color = wgpu::Color {
            r: f64::from(light.shadow_color[0].max(0.08)),
            g: f64::from(light.shadow_color[1].max(0.09)),
            b: f64::from(light.shadow_color[2].max(0.11)),
            a: 1.0,
        };

        let stats = SceneStats {
            cell_width: mesh.mesh.cell_width,
            cell_height: mesh.mesh.cell_height,
            total_markers: placed_markers.len(),
            unit_markers,
            scenery_markers,
            other_markers,
            local_lights: local_lights.len(),
            grsp_instances: grsp.as_ref().map_or(0, |g| g.instance_count as usize),
            m2_unit_sprites: 0,
            has_water: water.is_some(),
            has_colormap: landscape_tex.is_some(),
            ballistic_helpers_loaded,
        };
        let fog = mesh.mesh.landscape_shading.fog;

        Self {
            mesh,
            light,
            fog,
            clear_color,
            overlay_config,
            medi_surface,
            water_assets,
            terrain_renderer,
            detail_renderer,
            untextured_detail_renderer,
            model_renderer,
            shadow_map,
            water,
            billboard_renderer,
            grsp,
            m2_target_mode: false,
            m2_unit_billboards: None,
            overlay_renderer,
            terrain_mesh,
            lowered_terrain_vb,
            landscape_tex,
            untextured_tex,
            skmd_cache,
            placed_markers,
            local_lights,
            opaque_instance_buffer: M3InstanceBuffer::new(
                device,
                256,
                "Ballistic Opaque Model Instances",
            ),
            translucent_instance_buffer: M3InstanceBuffer::new(
                device,
                64,
                "Ballistic Translucent Model Instances",
            ),
            opaque_specs: Vec::new(),
            translucent_specs: Vec::new(),
            marker_revision: 1,
            cached_instance_key: None,
            instance_upload_count: 0,
            skmd_rebuild_count: 0,
            render_grid_buf,
            physics_grid_buf,
            media_grid_buf,
            terrain_type_buf,
            render_grid_dirty: true,
            physics_grid_dirty: true,
            media_grid_dirty: true,
            terrain_type_dirty: true,
            grid_overlay_upload_count: 0,
            marker_overlay_buf,
            editor_overlay_tris_buf,
            editor_overlay_lines_buf,
            cached_marker_mode: None,
            stats,
        }
    }

    pub fn mesh(&self) -> &M3MeshTag {
        &self.mesh
    }

    pub fn light(&self) -> M3GlobalLight {
        self.light
    }

    pub fn landscape_dimensions(&self) -> Option<(u32, u32)> {
        self.landscape_tex
            .as_ref()
            .map(|t| (t.texture.width(), t.texture.height()))
    }

    pub fn stats(&self) -> SceneStats {
        self.stats
    }

    pub fn skmd_cache_len(&self) -> usize {
        self.skmd_cache.len()
    }

    pub fn skmd_rebuild_count(&self) -> u64 {
        self.skmd_rebuild_count
    }

    pub fn instance_upload_count(&self) -> u64 {
        self.instance_upload_count
    }

    pub fn grid_overlay_upload_count(&self) -> u64 {
        self.grid_overlay_upload_count
    }

    pub fn marker_revision(&self) -> u64 {
        self.marker_revision
    }

    pub fn half_extents(&self) -> (f32, f32) {
        (
            f32::from(self.mesh.mesh.cell_width) * 0.5,
            f32::from(self.mesh.mesh.cell_height) * 0.5,
        )
    }

    pub fn terrain_height_at(&self, world_x: f32, world_z: f32) -> f32 {
        let (half_w, half_d) = self.half_extents();
        self.mesh
            .mesh
            .terrain_height_at(half_w - world_x, world_z + half_d)
    }

    fn mark_grid_overlays_dirty(&mut self) {
        self.render_grid_dirty = true;
        self.physics_grid_dirty = true;
        self.media_grid_dirty = true;
        self.terrain_type_dirty = true;
    }

    fn ensure_visible_grid_overlays(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        options: &ViewportDisplayOptions,
    ) {
        if options.show_terrain_type && self.terrain_type_dirty {
            self.terrain_type_buf.upload(
                device,
                queue,
                &build_terrain_type_triangles(&self.mesh.mesh),
            );
            self.terrain_type_dirty = false;
            self.grid_overlay_upload_count += 1;
        }
        if options.show_render_grid && self.render_grid_dirty {
            self.render_grid_buf.upload(
                device,
                queue,
                &build_grid_wireframe_lines(&self.mesh.mesh, GridOverlayKind::Render),
            );
            self.render_grid_dirty = false;
            self.grid_overlay_upload_count += 1;
        }
        if options.show_physics_grid && self.physics_grid_dirty {
            self.physics_grid_buf.upload(
                device,
                queue,
                &build_grid_wireframe_lines(&self.mesh.mesh, GridOverlayKind::Physics),
            );
            self.physics_grid_dirty = false;
            self.grid_overlay_upload_count += 1;
        }
        if options.show_media_grid && self.media_grid_dirty {
            self.media_grid_buf.upload(
                device,
                queue,
                &build_grid_wireframe_lines(&self.mesh.mesh, GridOverlayKind::Media),
            );
            self.media_grid_dirty = false;
            self.grid_overlay_upload_count += 1;
        }
    }

    pub fn rebuild_grid_overlays(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        self.render_grid_buf.upload(
            device,
            queue,
            &build_grid_wireframe_lines(&self.mesh.mesh, GridOverlayKind::Render),
        );
        self.physics_grid_buf.upload(
            device,
            queue,
            &build_grid_wireframe_lines(&self.mesh.mesh, GridOverlayKind::Physics),
        );
        self.media_grid_buf.upload(
            device,
            queue,
            &build_grid_wireframe_lines(&self.mesh.mesh, GridOverlayKind::Media),
        );
        self.terrain_type_buf.upload(
            device,
            queue,
            &build_terrain_type_triangles(&self.mesh.mesh),
        );
        self.render_grid_dirty = false;
        self.physics_grid_dirty = false;
        self.media_grid_dirty = false;
        self.terrain_type_dirty = false;
        self.grid_overlay_upload_count += 4;
    }

    pub fn placed_marker_overlays(&self) -> Vec<MarkerOverlayInput> {
        self.placed_markers
            .iter()
            .map(|m| MarkerOverlayInput {
                marker_type: m.marker_type,
                difficulty_flags: m.difficulty_flags,
                invisible: m.invisible,
                world_pos: m.world_pos,
                model_matrix: m.model_matrix,
                local_bounds: m.local_bounds,
                has_model: m.skmd_idx.is_some(),
            })
            .collect()
    }

    pub fn sync_terrain_and_water(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        editable: &M3EditableMesh,
        rebuild_water: bool,
    ) {
        self.mesh.mesh.cells = editable.mesh.cells.clone();
        self.terrain_mesh =
            TerrainMesh::from_mesh_tag(device, &self.mesh.mesh, 1.0, self.medi_surface, None);
        if rebuild_water {
            self.water = if self.terrain_mesh.num_media_indices > 0 {
                self.water_assets.as_ref().map(|(water_params, textures)| {
                    M3WaterRenderer::new(
                        device,
                        queue,
                        &self.terrain_renderer.uniform_bind_group_layout,
                        &self.overlay_config,
                        &self.mesh.mesh,
                        &self.light,
                        water_params,
                        textures,
                    )
                })
            } else {
                None
            };
            self.stats.has_water = self.water.is_some();
        }
        self.lowered_terrain_vb = if self.water.is_some()
            || M3WaterRenderer::mesh_has_render_height_offsets(&self.mesh.mesh)
        {
            Some(M3WaterRenderer::create_lowered_terrain_buffer(
                device,
                &self.terrain_mesh,
                &self.mesh.mesh,
            ))
        } else {
            None
        };
        let (lm_w, lm_h, lm_rgba) = build_m3_terrain_lightmap_rgba(&self.mesh.mesh, &self.light);
        self.detail_renderer
            .update_lightmap(device, queue, lm_w, lm_h, &lm_rgba);
        self.untextured_detail_renderer
            .update_lightmap(device, queue, lm_w, lm_h, &lm_rgba);
        self.mark_grid_overlays_dirty();
    }

    fn can_update_markers_in_place(&self, editable: &M3EditableMesh) -> bool {
        if self.placed_markers.len() != editable.mesh.markers.len()
            || self.mesh.mesh.markers.len() != editable.mesh.markers.len()
            || self.mesh.mesh.palettes != editable.mesh.palettes
        {
            return false;
        }
        self.mesh
            .mesh
            .markers
            .iter()
            .zip(&editable.mesh.markers)
            .all(|(old, new)| {
                old.marker_type == new.marker_type && old.palette_index == new.palette_index
            })
    }

    pub fn update_marker_transforms(&mut self, editable: &M3EditableMesh) -> bool {
        if !self.can_update_markers_in_place(editable) {
            return false;
        }
        let (half_w, half_d) = self.half_extents();
        self.mesh.mesh.markers = editable.mesh.markers.clone();
        self.mesh.mesh.marker_count = self.mesh.mesh.markers.len() as u32;

        for (placed, marker) in self
            .placed_markers
            .iter_mut()
            .zip(self.mesh.mesh.markers.iter())
        {
            placed.difficulty_flags = marker.difficulty_flags;
            placed.invisible = (marker.flags & MARKER_FLAG_INVISIBLE) != 0;
            let (world_pos, model_matrix) = marker_world_transform(
                marker,
                half_w,
                half_d,
                placed.obj_scale,
                placed.uses_pitch,
                placed.roll_source,
            );
            placed.world_pos = world_pos;
            placed.model_matrix = model_matrix;
            for att in &mut placed.attachments {
                att.world_matrix = m3_mat4_mul(model_matrix, att.local_bone_yup);
            }
        }

        self.local_lights = collect_local_lights_from_markers(&self.placed_markers);
        self.stats.local_lights = self.local_lights.len();
        self.cached_marker_mode = None;
        self.marker_revision = self.marker_revision.wrapping_add(1);
        true
    }

    pub fn sync_markers(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        archive: &TagArchive,
        ballistic_helper: Option<&TagArchive>,
        editable: &M3EditableMesh,
    ) {
        self.mesh.mesh.palettes = editable.mesh.palettes.clone();
        self.mesh.mesh.palette_count = self.mesh.mesh.palettes.len() as u32;
        self.mesh.mesh.markers = editable.mesh.markers.clone();
        self.mesh.mesh.marker_count = self.mesh.mesh.markers.len() as u32;
        self.refresh_markers(device, queue, archive, ballistic_helper);
    }

    pub fn refresh_markers(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        archive: &TagArchive,
        ballistic_helper: Option<&TagArchive>,
    ) {
        let (
            skmd_cache,
            placed_markers,
            local_lights,
            unit_markers,
            scenery_markers,
            other_markers,
            ballistic_helpers_loaded,
        ) = collect_editor_markers(
            archive,
            ballistic_helper,
            &self.mesh,
            device,
            queue,
            &self.model_renderer,
        );
        self.skmd_cache = skmd_cache;
        self.skmd_rebuild_count += 1;
        self.placed_markers = placed_markers;
        self.local_lights = local_lights;
        self.cached_marker_mode = None;
        self.marker_revision = self.marker_revision.wrapping_add(1);
        self.stats.total_markers = self.placed_markers.len();
        self.stats.unit_markers = unit_markers;
        self.stats.scenery_markers = scenery_markers;
        self.stats.other_markers = other_markers;
        self.stats.local_lights = self.local_lights.len();
        self.stats.ballistic_helpers_loaded = ballistic_helpers_loaded;
    }

    pub fn write_landscape_region(
        &self,
        queue: &wgpu::Queue,
        rect: PixelRect,
        rgba: &[u8],
    ) -> bool {
        if rect.width == 0 || rect.height == 0 {
            return false;
        }
        let Some(tex) = self.landscape_tex.as_ref() else {
            return false;
        };
        let tex_w = tex.texture.width();
        let tex_h = tex.texture.height();
        let in_bounds = rect.x.checked_add(rect.width).is_some_and(|x1| x1 <= tex_w)
            && rect
                .y
                .checked_add(rect.height)
                .is_some_and(|y1| y1 <= tex_h);
        if !in_bounds
            || mandrake_render::checked_rgba_len(rect.width, rect.height) != Some(rgba.len())
        {
            tracing::warn!(
                "Skipping misaligned landscape region write ({},{} {}x{}, {} B) for {}x{} texture",
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                rgba.len(),
                tex_w,
                tex_h,
            );
            return false;
        }
        tex.write_region(queue, rect, rgba);
        true
    }

    pub fn replace_landscape_rgba(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) {
        if width == 0
            || height == 0
            || mandrake_render::checked_rgba_len(width, height) != Some(rgba.len())
        {
            return;
        }
        if let Some(tex) = self.landscape_tex.as_ref()
            && tex.texture.width() == width
            && tex.texture.height() == height
        {
            tex.write_region(
                queue,
                PixelRect {
                    x: 0,
                    y: 0,
                    width,
                    height,
                },
                rgba,
            );
        } else {
            self.landscape_tex = Some(
                self.terrain_renderer
                    .create_landscape_texture(device, queue, width, height, rgba),
            );
        }
        self.stats.has_colormap = self.landscape_tex.is_some();
    }

    pub fn sync_terrain_txst(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        txst: &TxstTag,
    ) -> bool {
        let Some((w, h, rgba)) = build_m3_landscape_rgba(&self.mesh.mesh, txst, None) else {
            return false;
        };
        self.replace_landscape_rgba(device, queue, w, h, &rgba);
        true
    }

    pub fn set_custom_lightmap(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) {
        self.detail_renderer
            .update_lightmap(device, queue, width, height, rgba);
        self.untextured_detail_renderer
            .update_lightmap(device, queue, width, height, rgba);
    }

    pub fn restore_glli_lightmap(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let (lm_w, lm_h, lm_rgba) = build_m3_terrain_lightmap_rgba(&self.mesh.mesh, &self.light);
        self.detail_renderer
            .update_lightmap(device, queue, lm_w, lm_h, &lm_rgba);
        self.untextured_detail_renderer
            .update_lightmap(device, queue, lm_w, lm_h, &lm_rgba);
    }

    pub fn sync_glli(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, glli: &GlliTag) {
        self.light = M3GlobalLight::from_glli(glli);
        self.clear_color = wgpu::Color {
            r: f64::from(self.light.shadow_color[0].max(0.08)),
            g: f64::from(self.light.shadow_color[1].max(0.09)),
            b: f64::from(self.light.shadow_color[2].max(0.11)),
            a: 1.0,
        };
        let (lm_w, lm_h, lm_rgba) = build_m3_terrain_lightmap_rgba(&self.mesh.mesh, &self.light);
        self.detail_renderer
            .update_lightmap(device, queue, lm_w, lm_h, &lm_rgba);
        self.untextured_detail_renderer
            .update_lightmap(device, queue, lm_w, lm_h, &lm_rgba);
        self.model_renderer.update_light(queue, &self.light);
        if let Some(water) = self.water.as_mut() {
            water.update_light(queue, &self.light);
        }
    }

    pub fn sync_grsp(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, archive: &TagArchive) {
        self.grsp =
            BallisticGrsp::build(archive, &self.mesh, device, queue, &self.billboard_renderer);
        self.stats.grsp_instances = self.grsp.as_ref().map_or(0, |g| g.instance_count as usize);
    }

    pub fn sync_m2_unit_sprites(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enabled: bool,
        m2_ctx: Option<&mut Myth2TargetContext>,
        m3_archive: Option<&TagArchive>,
        native_m2_units: bool,
    ) {
        let mode_changed = self.m2_target_mode != enabled;
        self.m2_target_mode = enabled;
        if enabled && let Some(ctx) = m2_ctx {
            let built = M2UnitBillboards::build(
                &self.mesh,
                ctx,
                m3_archive,
                native_m2_units,
                device,
                queue,
                &self.billboard_renderer,
            );
            self.stats.m2_unit_sprites = built.instance_count as usize;
            self.m2_unit_billboards = Some(built);
        } else {
            self.m2_unit_billboards = None;
            self.stats.m2_unit_sprites = 0;
        }
        if mode_changed || enabled {
            self.cached_marker_mode = None;
            self.cached_instance_key = None;
        }
    }

    pub fn m2_fallback_labels(&self) -> &[([f32; 3], String)] {
        if !self.m2_target_mode {
            return &[];
        }
        self.m2_unit_billboards
            .as_ref()
            .map_or(&[], |b| b.fallback_labels.as_slice())
    }

    pub fn sync_local_lights(
        &mut self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        archive: &TagArchive,
        _ballistic_helper: Option<&TagArchive>,
    ) {
        let mut loli_cache: HashMap<FourCC, Option<(f32, [f32; 4])>> = HashMap::new();
        for marker in &mut self.placed_markers {
            for att in &mut marker.light_attachments {
                att.params = *loli_cache.entry(att.loli_id).or_insert_with(|| {
                    let raw = tag_data(archive, b"loli", att.loli_id)?;
                    let loli = LoliTag::from_bytes(&raw).ok()?;
                    let lp = M3LocalLightParams::from_loli(&loli);
                    Some((
                        lp.radius_cells,
                        [lp.color[0], lp.color[1], lp.color[2], lp.intensity],
                    ))
                });
            }
        }
        self.local_lights = collect_local_lights_from_markers(&self.placed_markers);
        self.stats.local_lights = self.local_lights.len();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_editor_overlays(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        brush: Option<&BrushCursorOverlay>,
        selected_cells: &HashSet<usize>,
        selected_markers: &HashSet<usize>,
        grid_kind: GridOverlayKind,
        axis_mode: AxisMode,
    ) {
        let (cell_tris, mut lines) =
            build_selected_cells_overlay(&self.mesh.mesh, selected_cells, grid_kind);
        if let Some(cursor) = brush {
            lines.extend(build_brush_cursor_lines(&self.mesh.mesh, cursor));
        }
        if !selected_markers.is_empty() {
            let marker_inputs = self.placed_marker_overlays();
            lines.extend(build_selected_markers_overlay(
                &marker_inputs,
                selected_markers,
                axis_mode,
            ));
        }
        self.editor_overlay_tris_buf
            .upload(device, queue, &cell_tris);
        self.editor_overlay_lines_buf.upload(device, queue, &lines);
    }

    fn ensure_marker_overlay(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mode: MarkerDisplayMode,
    ) {
        if self.cached_marker_mode == Some(mode) {
            return;
        }
        let inputs: Vec<MarkerOverlayInput> = self
            .placed_markers
            .iter()
            .map(|m| {
                let has_m2_sprite = self.m2_target_mode
                    && m.marker_type == MarkerPaletteEntry::TYPE_UNIT
                    && self
                        .m2_unit_billboards
                        .as_ref()
                        .is_some_and(|b| b.instance_count > 0);
                let has_model = match mode {
                    MarkerDisplayMode::SimpleModels => {
                        has_m2_sprite || (m.skmd_idx.is_some() && !m.is_helper_model)
                    }
                    MarkerDisplayMode::ComplexModels => has_m2_sprite || m.skmd_idx.is_some(),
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
            .collect();
        let verts = build_marker_overlay_lines(&inputs, mode);
        self.marker_overlay_buf.upload(device, queue, &verts);
        self.cached_marker_mode = Some(mode);
    }

    fn update_nearest_local_lights(&self, queue: &wgpu::Queue, cam_target: [f32; 3]) {
        if self.local_lights.is_empty() {
            return;
        }
        let mut ranked: Vec<(f32, PointLight)> = self
            .local_lights
            .iter()
            .map(|pl| {
                let dx = pl.pos[0] - cam_target[0];
                let dz = pl.pos[2] - cam_target[2];
                let score = (dx * dx + dz * dz).sqrt() - pl.pos[3];
                (score, *pl)
            })
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        let top: Vec<PointLight> = ranked
            .into_iter()
            .take(mandrake_m3_render::model::M3_MAX_LOCAL_LIGHTS)
            .map(|(_, pl)| pl)
            .collect();
        self.detail_renderer.update_local_lights(queue, &top);
        self.untextured_detail_renderer
            .update_local_lights(queue, &top);
        self.model_renderer.update_local_lights(queue, &top);
    }

    fn ensure_model_instances(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mode: MarkerDisplayMode,
    ) {
        let key = (self.marker_revision, mode, self.m2_target_mode);
        if self.cached_instance_key == Some(key) {
            return;
        }
        self.opaque_specs.clear();
        self.translucent_specs.clear();

        let mut opaque_entries = Vec::new();
        let mut translucent_entries = Vec::new();
        if mode.shows_models() {
            let show_complex = mode.shows_complex_attachments();
            let hide_m3_unit_models = self.m2_target_mode && self.m2_unit_billboards.is_some();
            for marker in &self.placed_markers {
                if hide_m3_unit_models && marker.marker_type == MarkerPaletteEntry::TYPE_UNIT {
                    continue;
                }
                let Some(skmd_idx) = marker.skmd_idx else {
                    continue;
                };
                if !show_complex && marker.is_helper_model {
                    continue;
                }
                let mut u = M3ModelUniforms::from_matrix(marker.model_matrix);
                if marker.invisible {
                    u.tint = [0.78, 0.86, 1.0, 0.55];
                    translucent_entries.push(ModelDrawEntry {
                        skmd_idx,
                        part_idx: marker.part_idx,
                        uniforms: u,
                    });
                } else {
                    opaque_entries.push(ModelDrawEntry {
                        skmd_idx,
                        part_idx: marker.part_idx,
                        uniforms: u,
                    });
                }
                if show_complex {
                    for att in &marker.attachments {
                        let mut cu = M3ModelUniforms::from_matrix(att.world_matrix);
                        if marker.invisible {
                            cu.tint = [0.78, 0.86, 1.0, 0.55];
                            translucent_entries.push(ModelDrawEntry {
                                skmd_idx: att.skmd_idx,
                                part_idx: att.part_idx,
                                uniforms: cu,
                            });
                        } else {
                            opaque_entries.push(ModelDrawEntry {
                                skmd_idx: att.skmd_idx,
                                part_idx: att.part_idx,
                                uniforms: cu,
                            });
                        }
                    }
                }
            }
        }

        let mut opaque_uniforms = Vec::with_capacity(opaque_entries.len());
        pack_batches(
            &mut opaque_entries,
            &mut opaque_uniforms,
            &mut self.opaque_specs,
        );
        self.opaque_instance_buffer
            .upload(device, queue, &opaque_uniforms);

        let mut translucent_uniforms = Vec::with_capacity(translucent_entries.len());
        pack_batches(
            &mut translucent_entries,
            &mut translucent_uniforms,
            &mut self.translucent_specs,
        );
        self.translucent_instance_buffer
            .upload(device, queue, &translucent_uniforms);

        self.cached_instance_key = Some(key);
        self.instance_upload_count += 1;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        color_srgb: &wgpu::TextureView,
        color_unorm: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        size: (u32, u32),
        editor_camera: &EditorCamera,
        options: &ViewportDisplayOptions,
        time_sec: f32,
    ) {
        let (width, height) = (size.0.max(1), size.1.max(1));
        let aspect = width as f32 / height as f32;
        let camera = editor_camera.to_camera();

        let uniforms = SceneUniforms::from_camera(&camera, aspect)
            .with_viewport(width, height)
            .with_fog(&self.fog);
        self.terrain_renderer.update_uniforms(queue, &uniforms);

        if let Some(water) = self.water.as_mut() {
            water.update_time(queue, time_sec);
        }
        self.update_nearest_local_lights(queue, camera.target);
        self.ensure_marker_overlay(device, queue, options.marker_mode);
        self.ensure_visible_grid_overlays(device, queue, options);
        self.ensure_model_instances(device, queue, options.marker_mode);

        let opaque_batches = resolve_batches(&self.skmd_cache, &self.opaque_specs);
        let translucent_batches = resolve_batches(&self.skmd_cache, &self.translucent_specs);
        let terrain_vb = self
            .lowered_terrain_vb
            .as_ref()
            .unwrap_or(&self.terrain_mesh.vertex_buffer);

        let render_shadows =
            options.marker_mode == MarkerDisplayMode::ComplexModels && !opaque_batches.is_empty();
        if render_shadows {
            let shadow_extent = (camera.distance * 1.15).clamp(8.0, 40.0);
            let shadow_u =
                self.shadow_map
                    .compute_uniforms(&self.light, camera.target, shadow_extent);
            self.shadow_map.upload_uniforms(queue, &shadow_u);
            self.shadow_map.render_static_occluders(
                encoder,
                &self.terrain_mesh,
                terrain_vb,
                self.opaque_instance_buffer.buffer(),
                &[],
            );
            self.shadow_map.render_shadow_map(
                encoder,
                self.opaque_instance_buffer.buffer(),
                &opaque_batches,
            );
        }

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Ballistic 3D Main Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_srgb,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(self.clear_color),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            if options.show_colormap {
                let terrain_tex_bg = self
                    .landscape_tex
                    .as_ref()
                    .map(|t| &t.bind_group)
                    .unwrap_or(&self.untextured_tex.bind_group);
                self.detail_renderer.render_terrain(
                    &mut pass,
                    &self.terrain_renderer,
                    &self.terrain_mesh,
                    Some(terrain_tex_bg),
                    terrain_vb,
                );
            } else {
                self.untextured_detail_renderer.render_terrain(
                    &mut pass,
                    &self.terrain_renderer,
                    &self.terrain_mesh,
                    Some(&self.untextured_tex.bind_group),
                    terrain_vb,
                );
            }

            if render_shadows {
                self.shadow_map.draw_on_terrain(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.terrain_mesh,
                    terrain_vb,
                );
            }

            if !opaque_batches.is_empty() {
                self.model_renderer.draw_instanced(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    self.opaque_instance_buffer.buffer(),
                    &opaque_batches,
                );
            }
            if !translucent_batches.is_empty() {
                self.model_renderer.draw_instanced_translucent(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    self.translucent_instance_buffer.buffer(),
                    &translucent_batches,
                );
            }
        }

        let has_m2_sprites = self.m2_target_mode
            && options.marker_mode.shows_models()
            && self
                .m2_unit_billboards
                .as_ref()
                .is_some_and(|b| b.instance_count > 0);
        let has_overlays = options.show_water && self.water.is_some()
            || options.show_ground_sprites && self.grsp.is_some()
            || has_m2_sprites
            || options.show_terrain_type
            || options.show_render_grid
            || options.show_physics_grid
            || options.show_media_grid
            || !self.marker_overlay_buf.is_empty()
            || !self.editor_overlay_tris_buf.is_empty()
            || !self.editor_overlay_lines_buf.is_empty();

        if has_overlays {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Ballistic 3D Overlay Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_unorm,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            if options.show_water
                && let Some(water) = &self.water
            {
                water.draw(&mut pass, &self.terrain_renderer.uniform_bind_group);
            }

            if options.show_ground_sprites
                && let Some(grsp) = &self.grsp
            {
                for (shard, range) in &grsp.shard_runs {
                    self.billboard_renderer.render_range(
                        &mut pass,
                        Some(&self.terrain_renderer.uniform_bind_group),
                        Some(grsp.atlas.shard_bind_group(*shard)),
                        &grsp.instance_buffer,
                        range.clone(),
                    );
                }
            }

            if has_m2_sprites
                && let Some(m2_sprites) = &self.m2_unit_billboards
                && let (Some(atlas), Some(buf)) = (&m2_sprites.atlas, &m2_sprites.instance_buffer)
            {
                for (shard, range) in &m2_sprites.shard_runs {
                    self.billboard_renderer.render_range(
                        &mut pass,
                        Some(&self.terrain_renderer.uniform_bind_group),
                        Some(atlas.shard_bind_group(*shard)),
                        buf,
                        range.clone(),
                    );
                }
            }

            if options.show_terrain_type {
                self.overlay_renderer.draw_triangles(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.terrain_type_buf,
                );
            }
            if options.show_render_grid {
                self.overlay_renderer.draw_lines(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.render_grid_buf,
                );
            }
            if options.show_physics_grid {
                self.overlay_renderer.draw_lines(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.physics_grid_buf,
                );
            }
            if options.show_media_grid {
                self.overlay_renderer.draw_lines(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.media_grid_buf,
                );
            }
            if !self.marker_overlay_buf.is_empty() {
                self.overlay_renderer.draw_lines(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.marker_overlay_buf,
                );
            }
            if !self.editor_overlay_tris_buf.is_empty() {
                self.overlay_renderer.draw_triangles(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.editor_overlay_tris_buf,
                );
            }
            if !self.editor_overlay_lines_buf.is_empty() {
                self.overlay_renderer.draw_lines(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    &self.editor_overlay_lines_buf,
                );
            }
        }
    }
}

struct SkmdCacheLoader<'a> {
    archive: &'a TagArchive,
    ballistic_helper: Option<&'a TagArchive>,
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    renderer: &'a M3ModelRenderer,
    txst_cache: TxstBindGroupCache,
    helper_txst_cache: TxstBindGroupCache,
    indices: HashMap<(bool, SkmdCacheKey), Option<usize>>,
    cache: Vec<M3StaticSkmd>,
}

impl<'a> SkmdCacheLoader<'a> {
    fn new(
        archive: &'a TagArchive,
        ballistic_helper: Option<&'a TagArchive>,
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        renderer: &'a M3ModelRenderer,
    ) -> Self {
        Self {
            archive,
            ballistic_helper,
            device,
            queue,
            renderer,
            txst_cache: TxstBindGroupCache::default(),
            helper_txst_cache: TxstBindGroupCache::default(),
            indices: HashMap::new(),
            cache: Vec::new(),
        }
    }

    fn load_or_get(
        &mut self,
        use_helper: bool,
        skmd_id: FourCC,
        preferred_state: &str,
        primary: Option<[u8; 3]>,
        secondary: Option<[u8; 3]>,
    ) -> Option<usize> {
        let src_archive = if use_helper {
            self.ballistic_helper?
        } else {
            self.archive
        };
        let cache_ref = if use_helper {
            &mut self.helper_txst_cache
        } else {
            &mut self.txst_cache
        };
        let (p_col, s_col) = cache_ref.canonical_colors(src_archive, skmd_id, primary, secondary);
        let key = (use_helper, (skmd_id, p_col, s_col));
        if let Some(&existing) = self.indices.get(&key) {
            return existing;
        }
        let loaded = load_static_skmd_cached(
            src_archive,
            skmd_id,
            preferred_state,
            p_col,
            s_col,
            self.device,
            self.queue,
            self.renderer,
            cache_ref,
        );
        let idx = loaded.map(|model| {
            let i = self.cache.len();
            self.cache.push(model);
            i
        });
        self.indices.insert(key, idx);
        idx
    }
}

#[allow(clippy::type_complexity)]
fn collect_editor_markers(
    archive: &TagArchive,
    ballistic_helper: Option<&TagArchive>,
    mesh: &M3MeshTag,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &M3ModelRenderer,
) -> (
    Vec<M3StaticSkmd>,
    Vec<PlacedEditorMarker>,
    Vec<PointLight>,
    usize,
    usize,
    usize,
    bool,
) {
    let mut loader = SkmdCacheLoader::new(archive, ballistic_helper, device, queue, renderer);
    let mut placed = Vec::with_capacity(mesh.mesh.markers.len());
    let mut lights = Vec::new();
    let mut unit_markers = 0usize;
    let mut scenery_markers = 0usize;
    let mut other_markers = 0usize;

    let mut scen_info: HashMap<FourCC, Option<(FourCC, f32, i16, bool)>> = HashMap::new();
    let mut unit_info: HashMap<FourCC, Option<(FourCC, f32, Option<[u8; 3]>, Option<[u8; 3]>)>> =
        HashMap::new();
    let mut proj_info: HashMap<FourCC, Option<(FourCC, f32)>> = HashMap::new();
    let mut loli_info: HashMap<FourCC, Option<(f32, [f32; 4])>> = HashMap::new();

    let mut helper_models_loaded = false;
    let mut helper_skmd_idx: HashMap<FourCC, Option<usize>> = HashMap::new();
    if ballistic_helper.is_some() {
        for id in [
            BALLISTIC_SKMD_SOUND,
            BALLISTIC_SKMD_OBSERVER,
            BALLISTIC_SKMD_PROJECTILE,
            BALLISTIC_SKMD_LPGR,
        ] {
            let loaded = loader.load_or_get(true, id, "", None, None);
            if loaded.is_some() {
                helper_models_loaded = true;
            }
            helper_skmd_idx.insert(id, loaded);
        }
    }

    let half_w = f32::from(mesh.mesh.cell_width) * 0.5;
    let half_d = f32::from(mesh.mesh.cell_height) * 0.5;

    for (marker_idx, marker) in mesh.mesh.markers.iter().enumerate() {
        let invisible = (marker.flags & MARKER_FLAG_INVISIBLE) != 0;
        let pal = mesh
            .mesh
            .palettes
            .iter()
            .filter(|p| p.marker_type == marker.marker_type)
            .nth(marker.palette_index as usize);

        let mut skmd_idx = None;
        let mut part_idx = 0usize;
        let mut obj_scale = 1.0f32;
        let mut uses_pitch = false;
        let mut roll_source = MarkerRollSource::Zero;
        let mut primary_color = None;
        let mut secondary_color = None;
        let mut is_helper_model = false;

        match marker.marker_type {
            MarkerPaletteEntry::TYPE_SCENERY => {
                scenery_markers += 1;
                if let Some(pal) = pal {
                    let info = *scen_info.entry(pal.tag_id).or_insert_with(|| {
                        let raw = tag_data(archive, b"scen", pal.tag_id)?;
                        let scen = M3SceneryTag::from_bytes(&raw).ok()?;
                        let id = scen.intact_skmd?;
                        let scale = object_scale_for(archive, scen.object_tag);
                        let rand_f = (scen.flags & SCENERY_FLAG_RANDOM_FACING) != 0;
                        Some((id, scale, scen.sequence_index, rand_f))
                    });
                    if let Some((id, scale, seq_idx, rand_f)) = info {
                        obj_scale = scale;
                        uses_pitch = !rand_f;
                        roll_source = MarkerRollSource::SceneryTypeData;
                        if let Some(idx) = loader.load_or_get(false, id, "", None, None) {
                            part_idx = loader.cache[idx].pick_part_index(seq_idx, marker_idx);
                            skmd_idx = Some(idx);
                        }
                    }
                }
            }
            MarkerPaletteEntry::TYPE_UNIT => {
                unit_markers += 1;
                if let Some(pal) = pal {
                    let info = *unit_info.entry(pal.tag_id).or_insert_with(|| {
                        let u_raw = tag_data(archive, b"unit", pal.tag_id)?;
                        let unit = M3UnitTag::from_bytes(&u_raw).ok()?;
                        let m_raw = tag_data(archive, b"mons", unit.monster_tag)?;
                        let mons = M3MonsterVisuals::from_bytes(&m_raw).ok()?;
                        let id = mons.skmd_tag?;
                        let scale = object_scale_for(archive, mons.object_tag);
                        Some((id, scale, unit.primary_color, unit.secondary_color))
                    });
                    if let Some((id, scale, pcol, scol)) = info {
                        obj_scale = scale;
                        primary_color = pcol;
                        secondary_color = scol;
                        if let Some(idx) = loader.load_or_get(false, id, "idle", pcol, scol) {
                            part_idx = loader.cache[idx].pick_part_index(-1, marker_idx);
                            skmd_idx = Some(idx);
                        }
                    }
                }
            }
            M3_MARKER_TYPE_PROJECTILE => {
                other_markers += 1;
                if let Some(pal) = pal {
                    let info = *proj_info.entry(pal.tag_id).or_insert_with(|| {
                        let raw = tag_data(archive, b"proj", pal.tag_id)?;
                        let proj = M3ProjectileTag::from_bytes(pal.tag_id, &raw).ok()?;
                        let id = proj.skmd_tag?;
                        let scale = object_scale_for(archive, proj.object_tag);
                        Some((id, scale))
                    });
                    if let Some((id, scale)) = info {
                        obj_scale = scale;
                        uses_pitch = true;
                        roll_source = MarkerRollSource::MarkerRoll;
                        if let Some(idx) = loader.load_or_get(false, id, "", None, None) {
                            part_idx = loader.cache[idx].pick_part_index(-1, marker_idx);
                            skmd_idx = Some(idx);
                        }
                    }
                }
                if skmd_idx.is_none()
                    && let Some(Some(idx)) = helper_skmd_idx.get(&BALLISTIC_SKMD_PROJECTILE)
                {
                    skmd_idx = Some(*idx);
                    is_helper_model = true;
                }
            }
            other => {
                other_markers += 1;
                if let Some(helper_id) = resolve_helper_skmd_id(other)
                    && let Some(Some(idx)) = helper_skmd_idx.get(&helper_id)
                {
                    skmd_idx = Some(*idx);
                    is_helper_model = true;
                }
            }
        }

        let (world_pos, model_matrix) =
            marker_world_transform(marker, half_w, half_d, obj_scale, uses_pitch, roll_source);

        let mut local_bounds = None;
        let mut attachments = Vec::new();
        let mut light_attachments = Vec::new();
        if let Some(idx) = skmd_idx {
            local_bounds = loader.cache[idx].part_bounds(part_idx);

            let att_effects = loader.cache[idx].attachments.clone();
            for att in att_effects {
                if let M3BoneEffectTag::Loli(loli_id) = att.tag {
                    let params = *loli_info.entry(loli_id).or_insert_with(|| {
                        let loli_raw = tag_data(archive, b"loli", loli_id)?;
                        let loli = LoliTag::from_bytes(&loli_raw).ok()?;
                        let lp = M3LocalLightParams::from_loli(&loli);
                        Some((
                            lp.radius_cells,
                            [lp.color[0], lp.color[1], lp.color[2], lp.intensity],
                        ))
                    });
                    light_attachments.push(PlacedLightAttachment {
                        loli_id,
                        local_pos: att.local_pos,
                        params,
                    });
                    if !invisible && let Some((radius_cells, color)) = params {
                        let pos = transform_point(&model_matrix, att.local_pos);
                        lights.push(PointLight {
                            pos: [pos[0], pos[1], pos[2], radius_cells],
                            color,
                        });
                    }
                }
            }

            if !is_helper_model && let Some(part) = loader.cache[idx].parts.get(part_idx) {
                let parent_scale = part.scale;
                let bone_children: Vec<(FourCC, [[f32; 4]; 4])> = part
                    .skmd_attachments
                    .iter()
                    .zip(part.attach_bones.iter())
                    .map(|(&(_, cid), &bm)| (cid, bm))
                    .collect();
                for (child_id, bone_mat) in bone_children {
                    if let Some(child_idx) =
                        loader.load_or_get(false, child_id, "", primary_color, secondary_color)
                        && let Some(child_part) = loader.cache[child_idx].parts.first()
                    {
                        let local_bone_yup =
                            attached_child_local_matrix(bone_mat, parent_scale, child_part.scale);
                        let world_matrix = m3_mat4_mul(model_matrix, local_bone_yup);
                        attachments.push(PlacedAttachment {
                            skmd_idx: child_idx,
                            part_idx: 0,
                            local_bone_yup,
                            world_matrix,
                        });
                    }
                }
            }
        }

        placed.push(PlacedEditorMarker {
            marker_type: marker.marker_type,
            difficulty_flags: marker.difficulty_flags,
            invisible,
            world_pos,
            model_matrix,
            obj_scale,
            uses_pitch,
            roll_source,
            skmd_idx,
            part_idx,
            is_helper_model,
            local_bounds,
            attachments,
            light_attachments,
        });
    }

    (
        loader.cache,
        placed,
        lights,
        unit_markers,
        scenery_markers,
        other_markers,
        helper_models_loaded,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ballistic_helper_skmd_ids_map_all_four_editor_marker_types() {
        assert_eq!(
            resolve_helper_skmd_id(MarkerPaletteEntry::TYPE_SOUND),
            Some(BALLISTIC_SKMD_SOUND)
        );
        assert_eq!(
            resolve_helper_skmd_id(MarkerPaletteEntry::TYPE_OBSERVER),
            Some(BALLISTIC_SKMD_OBSERVER)
        );
        assert_eq!(
            resolve_helper_skmd_id(M3_MARKER_TYPE_PROJECTILE),
            Some(BALLISTIC_SKMD_PROJECTILE)
        );
        assert_eq!(
            resolve_helper_skmd_id(M3_MARKER_TYPE_LOCAL_PROJ_GROUP),
            Some(BALLISTIC_SKMD_LPGR)
        );
        assert_eq!(resolve_helper_skmd_id(MarkerPaletteEntry::TYPE_UNIT), None);
        assert_eq!(
            resolve_helper_skmd_id(MarkerPaletteEntry::TYPE_SCENERY),
            None
        );
    }

    #[test]
    fn missing_ballistic_tag_returns_none_cleanly() {
        let dir = std::env::temp_dir().join(format!(
            "mandrake-ballistic-no-helper-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("plugins")).expect("mkdir");
        assert!(load_ballistic_helper_archive(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ballistic_grsp_preserves_layer_shard_and_groups_runs() {
        let frame_a = mandrake_view::billboard::AtlasFrame {
            index: 0,
            uv_min: [0.0, 0.0],
            uv_max: [0.5, 0.5],
            width: 32,
            height: 32,
            offset_x: 16,
            offset_y: 32,
            layer: 3,
            shard: 0,
        };
        let frame_b = mandrake_view::billboard::AtlasFrame {
            layer: 7,
            shard: 2,
            ..frame_a
        };
        let frame_c = mandrake_view::billboard::AtlasFrame {
            layer: 1,
            shard: 1,
            ..frame_a
        };
        let instances = vec![
            build_grsp_instance([0.0; 3], [1.0, 1.0], [0.5, 1.0], [1.0; 4], &frame_a),
            build_grsp_instance([1.0; 3], [1.0, 1.0], [0.5, 1.0], [1.0; 4], &frame_a),
            build_grsp_instance([2.0; 3], [1.0, 1.0], [0.5, 1.0], [1.0; 4], &frame_b),
            build_grsp_instance([3.0; 3], [1.0, 1.0], [0.5, 1.0], [1.0; 4], &frame_c),
            build_grsp_instance([4.0; 3], [1.0, 1.0], [0.5, 1.0], [1.0; 4], &frame_b),
        ];
        assert_eq!(instances[0].layer(), 3);
        assert_eq!(instances[0].atlas_shard(), 0);
        assert_eq!(instances[2].layer(), 7);
        assert_eq!(instances[2].atlas_shard(), 2);
        assert_eq!(instances[3].layer(), 1);
        assert_eq!(instances[3].atlas_shard(), 1);
        assert!(instances.iter().all(|b| {
            (b.flags & !mandrake_view::billboard::BILLBOARD_ATLAS_SHARD_MASK)
                == M3_BILLBOARD_FLAG_PREMULT_ADDITIVE
        }));
        assert_eq!(
            group_atlas_shard_runs(&instances),
            vec![(0, 0..2), (2, 2..3), (1, 3..4), (2, 4..5)]
        );
        assert!(group_atlas_shard_runs(&[]).is_empty());
    }
}
