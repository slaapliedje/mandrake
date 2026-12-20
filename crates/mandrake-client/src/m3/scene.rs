use std::collections::HashMap;

use mandrake_common::FourCC;
use mandrake_m3_render::tree_sway::{ExplosionWaveInput, ExplosionWaveSlice, ExplosionWaveTracker};
use mandrake_m3_render::{
    FireSparkInstance, FireVolumeInstance, GroundFireCardInstance, M3DetailRenderer,
    M3DynamicVertexBuffer, M3EnhancedFireRenderer, M3GroundMarkerRenderer, M3InstanceBuffer,
    M3InstancedBatch, M3ModelRenderer, M3ModelUniforms, M3PointShadowRenderer,
    M3PointShadowSlotDraws, M3SelectionAnimState, M3SelectionRenderer, M3SelectionUnitDraw,
    M3ShadowMapRenderer, M3StainDirtyCoalescer, M3TerrainStainSurface, M3WaterRenderer,
};
use mandrake_render::{
    BillboardRenderer, GtaoConfig, GtaoPass, LandscapeTexture, MAX_SHADOWED_POINT_LIGHTS,
    PointLight, PointLightShadowAtlas, RenderPipelineConfig, SelectedPointShadows, TerrainMesh,
    TerrainRenderer, select_shadowed_lights,
};
use mandrake_tag::TagArchive;
use mandrake_tag::m3::TxstTag;
use mandrake_tag::media::MediaDefinition;
use mandrake_tag::mesh::MeshFog;
use mandrake_view::m3::{
    M3LocalLightParams, M3WaterParams, build_m3_detail_map, build_m3_landscape_rgba,
    build_m3_terrain_lightmap_rgba, extract_m3_water_textures, skan_animation_frame_count,
};
use mandrake_view::media::{MediaSurface, MediaWobble};
use tracing::{info, warn};

use crate::m3_hud::M3HudGpu;

use super::effects::{
    DynamicBoneEffect, DynamicLpgrInput, DynamicLpgrKey, FootprintStamp, LpgrChainInfo,
    M3DynamicEffects, M3EffectSystem, M3FootprintTracker, M3GrspSystem, M3LightningSystem,
    M3ProjectileSprites, M3WeatherRain, build_effect_system, walk_lpgr_chain,
};
use super::enhanced_fire::{ContrailScratch, GroundFireBirth};
use super::map::{
    M3LocalLight, M3Map, SkmdCacheKey, collect_placed_models_and_lights, loli_flickers, tag_data,
};
use super::ragdoll::{PendingVisualLpgr, VisualPropRenderItem};
use super::skmd::{CachedSkmd, PlacedModel, TxstBindGroupCache};
use super::textures::{
    load_m3_ground_fire_textures, load_m3_ground_marker_renderer, load_m3_selection_renderer,
};

mod assets;
mod collect;
mod passes;
#[cfg(all(test, feature = "slow-tests"))]
#[path = "scene_tests.rs"]
mod tests;
mod types;

pub(super) use types::*;

pub(super) struct M3GpuScene {
    pub(super) terrain_renderer: TerrainRenderer,
    pub(super) m3_detail: Option<M3DetailRenderer>,
    pub(super) m3_model_renderer: M3ModelRenderer,
    pub(super) shadow_map: M3ShadowMapRenderer,
    pub(super) point_shadow_atlas: PointLightShadowAtlas,
    pub(super) point_shadow_renderer: M3PointShadowRenderer,
    pub(super) point_shadow_instance_buffer: M3InstanceBuffer,
    pub(super) uploaded_point_shadow_uniforms: Vec<M3ModelUniforms>,
    #[cfg(all(test, feature = "slow-tests"))]
    pub(super) point_shadow_upload_count: u64,
    pub(super) point_light_shadows_enabled: bool,
    pub(super) last_selected_point_shadows: SelectedPointShadows,
    pub(super) scratch_point_shadow_uniforms: Vec<M3ModelUniforms>,
    pub(super) scratch_point_shadow_entries: Vec<VisibleModelEntry>,
    pub(super) scratch_point_shadow_specs: Vec<InstancedBatchSpec>,
    pub(super) scratch_point_shadow_scenery_indices: Vec<u32>,
    pub(super) scratch_point_shadow_dyn_keys: std::collections::HashSet<PointShadowDynKey>,
    pub(super) scratch_point_shadow_dedup_dynamic: Vec<VisibleModelEntry>,
    pub(super) water: Option<M3WaterRenderer>,
    pub(super) lowered_terrain_vb: Option<wgpu::Buffer>,
    pub(super) lowered_terrain_verts: Option<Vec<mandrake_render::TerrainVertex>>,
    pub(super) applied_mesh_height_epoch: u64,
    pub(super) billboard_renderer: BillboardRenderer,
    pub(super) terrain_mesh: TerrainMesh,
    pub(super) landscape_tex: Option<LandscapeTexture>,
    pub(super) terrain_stains: Option<M3TerrainStainSurface>,
    pub(super) stain_txst_cache: HashMap<FourCC, Vec<(u32, u32, Vec<u8>)>>,
    pub(super) painted_blood_marks: usize,
    pub(super) painted_ground_stains: usize,
    pub(super) footprint_tracker: M3FootprintTracker,
    pub(super) scratch_footprints: Vec<FootprintStamp>,
    pub(super) scratch_stain_dirty: Vec<mandrake_view::landscape::PixelRect>,
    pub(super) stain_coalescer: M3StainDirtyCoalescer,
    pub(super) render_frame_id: u64,
    pub(super) txst_bind_group_cache: TxstBindGroupCache,
    pub(super) skmd_cache: Vec<CachedSkmd>,
    pub(super) skmd_part_bounds: Vec<Vec<Option<LocalBounds>>>,
    pub(super) skmd_indices: HashMap<SkmdCacheKey, Option<usize>>,
    pub(super) unit_colors: HashMap<FourCC, UnitTeamColors>,
    pub(super) mons_ambient_lpgr: HashMap<FourCC, Option<FourCC>>,
    pub(super) loli_cache: HashMap<FourCC, Option<(M3LocalLightParams, bool)>>,
    pub(super) lpgr_cache: HashMap<FourCC, std::sync::Arc<LpgrChainInfo>>,
    pub(super) extinguished_lpgrs: std::collections::HashSet<DynamicLpgrKey>,
    pub(super) last_lpgr_tick: u32,
    pub(super) last_lpgr_spawn_id: u64,
    pub(super) proj_contrail_lpgr: HashMap<FourCC, Option<FourCC>>,
    pub(super) next_detached_seed: u32,
    pub(super) placed_models: Vec<PlacedModel>,
    pub(super) static_instance_buffer: M3InstanceBuffer,
    pub(super) static_occluder_instance_buffer: M3InstanceBuffer,
    pub(super) dynamic_instance_buffer: M3InstanceBuffer,
    pub(super) uploaded_static_uniforms: Vec<M3ModelUniforms>,
    pub(super) uploaded_static_occluder_uniforms: Vec<M3ModelUniforms>,
    pub(super) uploaded_static_occluder_specs: Vec<InstancedBatchSpec>,
    pub(super) static_occluder_manifest_epoch: u64,
    pub(super) static_upload_count: u64,
    pub(super) static_bundle_epoch: u64,
    pub(super) scenery_spatial: ScenerySpatialState,
    pub(super) static_visibility_cache_key: Option<StaticSceneryCacheKey>,
    pub(super) static_cache_tick_dep: Option<u32>,
    pub(super) static_cache_has_dynamic_arena: bool,
    pub(super) static_pose_skmds: Vec<usize>,
    pub(super) cached_placed_lpgrs: Vec<DynamicBoneEffect>,
    pub(super) cached_static_scenery_lpgrs: Vec<OrderedStaticLpgr>,
    pub(super) scratch_dynamic_scenery_lpgrs: Vec<OrderedStaticLpgr>,
    pub(super) uploaded_local_lights: Vec<PointLight>,
    #[cfg(test)]
    pub(super) static_visibility_cache_hits: u64,
    #[cfg(test)]
    pub(super) local_lights_upload_count: u64,
    pub(super) scenery_transform_cache: Vec<Option<CachedSceneryTransform>>,
    pub(super) proj_transform_cache: Vec<Option<CachedProjectileTransform>>,
    pub(super) dynamic_vertex_buffer: M3DynamicVertexBuffer,
    pub(super) blended_pose_cache: HashMap<BlendedPoseKey, CachedBlendedPose>,
    pub(super) frame_blended_slices: HashMap<BlendedPoseKey, u64>,
    pub(super) scratch_arena_manifest: Vec<DynamicArenaEntryId>,
    pub(super) uploaded_arena_manifest: Vec<DynamicArenaEntryId>,
    pub(super) next_arena_version: u64,
    pub(super) pose_cache_hits: u64,
    pub(super) pose_cache_misses: u64,
    pub(super) tree_sway_cache_hits: u64,
    pub(super) tree_sway_cache_misses: u64,
    pub(super) scratch_verts: Vec<mandrake_view::model::ModelVertex>,
    pub(super) scratch_bones: Vec<[[f32; 4]; 4]>,
    pub(super) scratch_skan_world: Vec<[[f32; 4]; 4]>,
    pub(super) scratch_qv: Vec<[f32; 4]>,
    pub(super) prev_proj_lookup: HashMap<usize, usize>,
    pub(super) prev_proj_lookup_key: Option<(u32, usize)>,
    pub(super) scratch_candidate_lights: Vec<(f32, PointLight)>,
    pub(super) scratch_active_lights: Vec<PointLight>,
    pub(super) scratch_visible_scenery: Vec<VisibleModelEntry>,
    pub(super) scratch_shadow_static: Vec<VisibleModelEntry>,
    pub(super) scratch_visible_dynamic: Vec<VisibleModelEntry>,
    pub(super) scratch_shadow_dynamic: Vec<VisibleModelEntry>,
    pub(super) scratch_visible_translucent: Vec<VisibleModelEntry>,
    pub(super) scratch_static_uniforms: Vec<M3ModelUniforms>,
    pub(super) scratch_static_occluder_uniforms: Vec<M3ModelUniforms>,
    pub(super) scratch_dynamic_uniforms: Vec<M3ModelUniforms>,
    pub(super) scratch_static_batch_specs: Vec<InstancedBatchSpec>,
    pub(super) scratch_static_occluder_batch_specs: Vec<InstancedBatchSpec>,
    pub(super) scratch_dynamic_batch_specs: Vec<InstancedBatchSpec>,
    pub(super) scratch_shadow_dynamic_batch_specs: Vec<InstancedBatchSpec>,
    pub(super) scratch_translucent_batch_specs: Vec<InstancedBatchSpec>,
    pub(super) scratch_dynamic_lpgrs: Vec<DynamicBoneEffect>,
    pub(super) scratch_static_attachments: Vec<StaticAttachmentEntry>,
    pub(super) scratch_dynamic_emitters: Vec<DynamicLpgrInput>,
    pub(super) scratch_lpgr_lights: Vec<LpgrLightEntry>,
    pub(super) scratch_detached_lights: Vec<DetachedLightEntry>,
    pub(super) scratch_visual_props: Vec<VisualPropRenderItem>,
    pub(super) scratch_pending_visual_lpgrs: Vec<PendingVisualLpgr>,
    pub(super) scratch_unit_selection_extras: Vec<UnitSelectionExtra>,
    pub(super) skmd_selection_bounds: HashMap<FourCC, Vec<(f32, f32)>>,
    pub(super) mons_selection_skmd: HashMap<FourCC, Option<FourCC>>,
    pub(super) scratch_selection_units: Vec<M3SelectionUnitDraw>,
    pub(super) target_object_highlight: Option<M3SelectionUnitDraw>,
    pub(super) show_all_status_bars: bool,
    pub(super) tree_sway: HashMap<usize, CachedTreeSway>,
    pub(super) explosion_tracker: ExplosionWaveTracker,
    pub(super) last_sway_tick: Option<u32>,
    pub(super) scratch_sway_inputs: Vec<ExplosionWaveInput>,
    pub(super) scratch_sway_waves: Vec<ExplosionWaveSlice>,
    pub(super) local_lights: Vec<M3LocalLight>,
    pub(super) effects: Option<M3EffectSystem>,
    pub(super) dynamic_effects: M3DynamicEffects,
    pub(super) proj_sprites: M3ProjectileSprites,
    pub(super) lightning: Option<M3LightningSystem>,
    pub(super) ground_markers: Option<M3GroundMarkerRenderer>,
    pub(super) selection_rings: Option<M3SelectionRenderer>,
    pub(super) scen_count: usize,
    pub(super) unit_count: usize,
    pub(super) grsp: Option<M3GrspSystem>,
    pub(super) weather_rain: Option<M3WeatherRain>,
    pub(super) enhanced_fire: Option<M3EnhancedFireRenderer>,
    pub(super) scratch_fire_ground_cards: Vec<GroundFireCardInstance>,
    pub(super) scratch_fire_volumes: Vec<FireVolumeInstance>,
    pub(super) scratch_fire_sparks: Vec<FireSparkInstance>,
    pub(super) ground_fire_birth: HashMap<(i16, i16), GroundFireBirth>,
    pub(super) ground_fire_stamp: u64,
    pub(super) last_ground_fire_t: Option<f32>,
    pub(super) contrail_scratch: ContrailScratch,
    pub(super) scene_format: wgpu::TextureFormat,
    pub(super) scene_size: (u32, u32),
    pub(super) ao_config: GtaoConfig,
    pub(super) gtao: Option<GtaoPass>,
    pub(super) hud: M3HudGpu,
    pub(super) fog: MeshFog,
    pub(super) clear_color: wgpu::Color,
    pub(crate) streamer: crate::asset_stream::AssetStreamer,
    pending_m3_detail: Option<PendingM3Detail>,
}

struct PendingM3Detail {
    batch_id: u64,
    final_uniforms: mandrake_m3_render::M3DetailUniforms,
    remaining_layers: usize,
}

impl M3GpuScene {
    pub(super) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &M3Map,
        scene_format: wgpu::TextureFormat,
        interface_format: wgpu::TextureFormat,
        size: (u32, u32),
        live_sim: bool,
    ) -> Self {
        Self::new_with_streaming(
            device,
            queue,
            map,
            scene_format,
            interface_format,
            size,
            live_sim,
            false,
            crate::args::DEFAULT_STREAM_BUDGET_MB,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn new_with_streaming(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &M3Map,
        scene_format: wgpu::TextureFormat,
        interface_format: wgpu::TextureFormat,
        size: (u32, u32),
        live_sim: bool,
        async_streaming: bool,
        stream_budget_mb: f32,
    ) -> Self {
        let config = RenderPipelineConfig {
            width: size.0,
            height: size.1,
            target_format: scene_format,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
        };

        let mut terrain_renderer = TerrainRenderer::new(device, queue, &config);
        let point_shadow_atlas = PointLightShadowAtlas::new(device, queue);
        terrain_renderer.attach_point_shadow_atlas(device, &point_shadow_atlas);
        let mut m3_model_renderer = M3ModelRenderer::new(
            device,
            queue,
            &terrain_renderer.uniform_bind_group_layout,
            &config,
        );
        let point_shadow_renderer = M3PointShadowRenderer::new(
            device,
            point_shadow_atlas.face_bind_group_layout(),
            &m3_model_renderer.texture_bind_group_layout,
        );
        let billboard_renderer = BillboardRenderer::new(
            device,
            queue,
            &RenderPipelineConfig {
                target_format: interface_format,
                ..config.clone()
            },
        );

        let medi_def = map.mesh.media_tag.and_then(|id| {
            let raw = tag_data(&map.archive, b"medi", id)?;
            let def = MediaDefinition::from_bytes(id, &raw).ok()?;
            let surface = MediaSurface {
                mesh_flags: 0,
                wobble: MediaWobble::from_media_bytes(&raw),
            };
            let water_params = M3WaterParams::from_medi_bytes(&raw).unwrap_or_default();
            Some((def, surface, water_params))
        });
        let terrain_mesh = TerrainMesh::from_mesh_tag(
            device,
            &map.mesh.mesh,
            1.0,
            medi_def.as_ref().map(|(_, s, _)| *s),
            None,
        );

        let water = if terrain_mesh.num_media_indices > 0 {
            medi_def
                .as_ref()
                .and_then(|(def, _, water_params)| {
                    let txst_id = def.collection_reference?;
                    let data = tag_data(&map.archive, b"txst", txst_id)?;
                    let txst = TxstTag::from_bytes(&data).ok()?;
                    let textures = extract_m3_water_textures(&txst);
                    textures[0].as_ref()?;
                    Some((*water_params, textures))
                })
                .map(|(water_params, textures)| {
                    let renderer = M3WaterRenderer::new(
                        device,
                        queue,
                        &terrain_renderer.uniform_bind_group_layout,
                        &RenderPipelineConfig {
                            target_format: interface_format,
                            ..config.clone()
                        },
                        &map.mesh.mesh,
                        &map.light,
                        &water_params,
                        &textures,
                    );
                    let layer_count = textures.iter().filter(|t| t.is_some()).count();
                    info!(
                        "Myth III: water surface enabled ({} indices, {} txst layers)",
                        renderer.num_indices, layer_count
                    );
                    renderer
                })
        } else {
            None
        };

        let lowered_terrain_vb =
            if water.is_some() || M3WaterRenderer::mesh_has_render_height_offsets(&map.mesh.mesh) {
                Some(M3WaterRenderer::create_lowered_terrain_buffer(
                    device,
                    &terrain_mesh,
                    &map.mesh.mesh,
                ))
            } else {
                None
            };

        let mut streamer =
            crate::asset_stream::AssetStreamer::new(async_streaming, stream_budget_mb);
        let terrain_txst = map
            .mesh
            .terrain_txst
            .and_then(|id| tag_data(&map.archive, b"txst", id))
            .and_then(|d| TxstTag::from_bytes(&d).ok())
            .map(std::sync::Arc::new);
        let landscape_rgba = terrain_txst
            .as_deref()
            .and_then(|txst| build_m3_landscape_rgba(&map.mesh.mesh, txst, None));
        let landscape_tex = landscape_rgba.as_ref().map(|(w, h, rgba)| {
            terrain_renderer.create_landscape_texture(device, queue, *w, *h, rgba)
        });
        if landscape_tex.is_none() {
            warn!(
                "Myth III: failed to build terrain texture from txst {:?}",
                map.mesh.terrain_txst
            );
        }

        let hud = M3HudGpu::new(
            device,
            queue,
            &map.archive,
            &map.mesh,
            landscape_rgba
                .as_ref()
                .map(|(w, h, b)| (*w, *h, b.as_slice())),
            interface_format,
        );

        let sync_detail = if !async_streaming {
            terrain_txst.as_deref().and_then(|t_txst| {
                let detail_id = map.mesh.detail_txst?;
                let d_bytes = tag_data(&map.archive, b"txst", detail_id)?;
                let d_txst = TxstTag::from_bytes(&d_bytes).ok()?;
                build_m3_detail_map(&map.mesh.mesh, t_txst, &d_txst)
            })
        } else {
            if let (Some(t_txst), Some(detail_id)) = (terrain_txst.as_ref(), map.mesh.detail_txst)
                && let Some(d_bytes) = tag_data(&map.archive, b"txst", detail_id)
            {
                let (max_dim, max_array_layers) = mandrake_m3_render::detail_array_limits(device);
                let batch_id = streamer.next_batch_id();
                streamer.submit(
                    mandrake_render::upload_budget::UploadPriority::High,
                    crate::asset_stream::StreamDecodeJob::M3DetailMap(Box::new(
                        crate::asset_stream::M3DetailDecodeJob {
                            batch_id,
                            priority: mandrake_render::upload_budget::UploadPriority::High,
                            cell_width: map.mesh.mesh.cell_width,
                            cell_height: map.mesh.mesh.cell_height,
                            terrain_txst: std::sync::Arc::clone(t_txst),
                            detail_txst_bytes: d_bytes,
                            max_dim,
                            max_array_layers,
                        },
                    )),
                );
            }
            None
        };
        if let Some(detail) = sync_detail.as_ref() {
            info!(
                "Myth III: {} detail layers ({}x{} masks) from txst {:?}",
                detail.layers.len(),
                detail.mask_width,
                detail.mask_height,
                map.mesh.detail_txst,
            );
        }
        let (lm_w, lm_h, lm_rgba) = build_m3_terrain_lightmap_rgba(&map.mesh.mesh, &map.light);
        let m3_detail = Some(M3DetailRenderer::new(
            device,
            queue,
            &terrain_renderer,
            sync_detail.as_ref(),
            (lm_w, lm_h, &lm_rgba),
        ));

        m3_model_renderer.update_light(queue, &map.light);
        if let Some((ew, eh, ergba)) = load_m3_mesh_envmap_rgba(&map.archive, map.mesh.mesh.mesh_id)
        {
            m3_model_renderer.set_envmap(device, queue, ew, eh, &ergba);
        }

        let (
            skmd_cache,
            skmd_indices,
            placed_models,
            local_lights,
            raw_emitters,
            scen_count,
            unit_count,
        ) = collect_placed_models_and_lights(map, device, queue, &m3_model_renderer, !live_sim);

        let shadow_map = M3ShadowMapRenderer::new(
            device,
            &terrain_renderer.uniform_bind_group_layout,
            &m3_model_renderer,
            &config,
        );

        let effects = build_effect_system(
            &map.archive,
            &map.mesh.mesh,
            &raw_emitters,
            device,
            queue,
            &billboard_renderer,
        );

        let grsp = M3GrspSystem::new(map, device, queue, &billboard_renderer);
        let weather_rain = M3WeatherRain::new(map, device, queue, &billboard_renderer);
        let overlay_pipeline_config = RenderPipelineConfig {
            target_format: interface_format,
            ..config.clone()
        };
        let ground_markers = load_m3_ground_marker_renderer(
            &map.archive,
            device,
            queue,
            &terrain_renderer.uniform_bind_group_layout,
            &overlay_pipeline_config,
        );
        let selection_rings = load_m3_selection_renderer(
            &map.archive,
            device,
            queue,
            &terrain_renderer.uniform_bind_group_layout,
            &overlay_pipeline_config,
        );
        let lightning = M3LightningSystem::new(
            &map.archive,
            device,
            queue,
            &terrain_renderer.uniform_bind_group_layout,
            &overlay_pipeline_config,
        );

        let clear_color = wgpu::Color {
            r: f64::from(map.light.shadow_color[0]),
            g: f64::from(map.light.shadow_color[1]),
            b: f64::from(map.light.shadow_color[2]),
            a: 1.0,
        };

        let terrain_stains = landscape_rgba.map(|(w, h, rgba)| {
            M3TerrainStainSurface::new(
                w,
                h,
                map.mesh.mesh.cell_width,
                map.mesh.mesh.cell_height,
                rgba,
            )
        });

        Self {
            terrain_renderer,
            m3_detail,
            m3_model_renderer,
            shadow_map,
            point_shadow_atlas,
            point_shadow_renderer,
            point_shadow_instance_buffer: M3InstanceBuffer::new(
                device,
                128,
                "M3 Point Shadow Model Instance Buffer",
            ),
            uploaded_point_shadow_uniforms: Vec::new(),
            #[cfg(all(test, feature = "slow-tests"))]
            point_shadow_upload_count: 0,
            point_light_shadows_enabled: false,
            last_selected_point_shadows: SelectedPointShadows::empty(),
            scratch_point_shadow_uniforms: Vec::new(),
            scratch_point_shadow_entries: Vec::new(),
            scratch_point_shadow_specs: Vec::new(),
            scratch_point_shadow_scenery_indices: Vec::new(),
            scratch_point_shadow_dyn_keys: std::collections::HashSet::new(),
            scratch_point_shadow_dedup_dynamic: Vec::new(),
            water,
            lowered_terrain_vb,
            lowered_terrain_verts: None,
            applied_mesh_height_epoch: 0,
            billboard_renderer,
            terrain_mesh,
            landscape_tex,
            terrain_stains,
            stain_txst_cache: HashMap::new(),
            painted_blood_marks: 0,
            painted_ground_stains: 0,
            footprint_tracker: M3FootprintTracker::default(),
            scratch_footprints: Vec::new(),
            scratch_stain_dirty: Vec::new(),
            stain_coalescer: M3StainDirtyCoalescer::default(),
            render_frame_id: 0,
            txst_bind_group_cache: TxstBindGroupCache::default(),
            skmd_cache,
            skmd_part_bounds: Vec::new(),
            skmd_indices,
            unit_colors: HashMap::new(),
            mons_ambient_lpgr: HashMap::new(),
            loli_cache: HashMap::new(),
            lpgr_cache: HashMap::new(),
            extinguished_lpgrs: std::collections::HashSet::new(),
            last_lpgr_tick: 0,
            last_lpgr_spawn_id: 0,
            proj_contrail_lpgr: HashMap::new(),
            next_detached_seed: 1,
            placed_models,
            static_instance_buffer: M3InstanceBuffer::new(
                device,
                256,
                "M3 Static Model Instance Buffer",
            ),
            static_occluder_instance_buffer: M3InstanceBuffer::new(
                device,
                256,
                "M3 Static Occluder Instance Buffer",
            ),
            dynamic_instance_buffer: M3InstanceBuffer::new(
                device,
                256,
                "M3 Dynamic Model Instance Buffer",
            ),
            uploaded_static_uniforms: Vec::new(),
            uploaded_static_occluder_uniforms: Vec::new(),
            uploaded_static_occluder_specs: Vec::new(),
            static_occluder_manifest_epoch: 0,
            static_upload_count: 0,
            static_bundle_epoch: 1,
            scenery_spatial: ScenerySpatialState::default(),
            static_visibility_cache_key: None,
            static_cache_tick_dep: None,
            static_cache_has_dynamic_arena: false,
            static_pose_skmds: Vec::new(),
            cached_placed_lpgrs: Vec::new(),
            cached_static_scenery_lpgrs: Vec::new(),
            scratch_dynamic_scenery_lpgrs: Vec::new(),
            uploaded_local_lights: Vec::new(),
            #[cfg(test)]
            static_visibility_cache_hits: 0,
            #[cfg(test)]
            local_lights_upload_count: 0,
            scenery_transform_cache: Vec::new(),
            proj_transform_cache: Vec::new(),
            dynamic_vertex_buffer: M3DynamicVertexBuffer::new(
                device,
                4096,
                "M3 Dynamic Model Vertex Arena",
            ),
            blended_pose_cache: HashMap::new(),
            frame_blended_slices: HashMap::new(),
            scratch_arena_manifest: Vec::new(),
            uploaded_arena_manifest: Vec::new(),
            next_arena_version: 0,
            pose_cache_hits: 0,
            pose_cache_misses: 0,
            tree_sway_cache_hits: 0,
            tree_sway_cache_misses: 0,
            scratch_verts: Vec::new(),
            scratch_bones: Vec::new(),
            scratch_skan_world: Vec::new(),
            scratch_qv: Vec::new(),
            prev_proj_lookup: HashMap::new(),
            prev_proj_lookup_key: None,
            scratch_candidate_lights: Vec::new(),
            scratch_active_lights: Vec::with_capacity(
                mandrake_m3_render::model::M3_MAX_LOCAL_LIGHTS,
            ),
            scratch_visible_scenery: Vec::new(),
            scratch_shadow_static: Vec::new(),
            scratch_visible_dynamic: Vec::new(),
            scratch_shadow_dynamic: Vec::new(),
            scratch_visible_translucent: Vec::new(),
            scratch_static_uniforms: Vec::new(),
            scratch_static_occluder_uniforms: Vec::new(),
            scratch_dynamic_uniforms: Vec::new(),
            scratch_static_batch_specs: Vec::new(),
            scratch_static_occluder_batch_specs: Vec::new(),
            scratch_dynamic_batch_specs: Vec::new(),
            scratch_shadow_dynamic_batch_specs: Vec::new(),
            scratch_translucent_batch_specs: Vec::new(),
            scratch_dynamic_lpgrs: Vec::new(),
            scratch_static_attachments: Vec::new(),
            scratch_dynamic_emitters: Vec::new(),
            scratch_lpgr_lights: Vec::new(),
            scratch_detached_lights: Vec::new(),
            scratch_visual_props: Vec::new(),
            scratch_pending_visual_lpgrs: Vec::new(),
            scratch_unit_selection_extras: Vec::new(),
            skmd_selection_bounds: HashMap::new(),
            mons_selection_skmd: HashMap::new(),
            scratch_selection_units: Vec::new(),
            target_object_highlight: None,
            show_all_status_bars: false,
            tree_sway: HashMap::new(),
            explosion_tracker: ExplosionWaveTracker::default(),
            last_sway_tick: None,
            scratch_sway_inputs: Vec::new(),
            scratch_sway_waves: Vec::new(),
            local_lights,
            effects,
            dynamic_effects: M3DynamicEffects::new(),
            proj_sprites: M3ProjectileSprites::new(),
            lightning,
            ground_markers,
            selection_rings,
            scen_count,
            unit_count,
            grsp,
            weather_rain,
            enhanced_fire: None,
            scratch_fire_ground_cards: Vec::new(),
            scratch_fire_volumes: Vec::new(),
            scratch_fire_sparks: Vec::new(),
            ground_fire_birth: HashMap::new(),
            ground_fire_stamp: 0,
            last_ground_fire_t: None,
            contrail_scratch: ContrailScratch::default(),
            scene_format,
            scene_size: size,
            ao_config: GtaoConfig::default(),
            gtao: None,
            hud,
            // The original Myth III renderer does not apply the legacy mesh header fog fields.
            fog: MeshFog::default(),
            clear_color,
            streamer,
            pending_m3_detail: None,
        }
    }

    pub(in crate::m3) fn pump_streaming(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.streamer.is_idle() {
            return;
        }
        self.run_streaming_step(device, queue, false);
    }

    pub(in crate::m3) fn drain_streaming_sync(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) {
        if self.streamer.is_idle() {
            return;
        }
        self.run_streaming_step(device, queue, true);
    }

    fn run_streaming_step(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, blocking: bool) {
        use crate::asset_stream::{StreamUploadOutcome, StreamUploadPayload};

        let streamer = &mut self.streamer;
        let m3_detail = &mut self.m3_detail;
        let pending_detail = &mut self.pending_m3_detail;
        let txst_cache = &mut self.txst_bind_group_cache;
        let skmd_cache = &mut self.skmd_cache;
        let static_bundle_epoch = &mut self.static_bundle_epoch;
        let model_renderer = &self.m3_model_renderer;

        let mut handle_payload = |payload: StreamUploadPayload| -> StreamUploadOutcome {
            match payload {
                StreamUploadPayload::M3DetailStart(start) => {
                    if let Some(detail_renderer) = m3_detail.as_mut() {
                        detail_renderer
                            .textures
                            .stage_detail_spec(device, queue, &start.spec);
                        if start.total_layers == 0 {
                            detail_renderer
                                .textures
                                .activate_detail_layers(queue, &start.final_uniforms);
                            *pending_detail = None;
                        } else {
                            *pending_detail = Some(PendingM3Detail {
                                batch_id: start.batch_id,
                                final_uniforms: start.final_uniforms,
                                remaining_layers: start.total_layers,
                            });
                        }
                    }
                    StreamUploadOutcome::NONE
                }
                StreamUploadPayload::M3DetailLayer { batch_id, layer } => {
                    let mut bytes = 0usize;
                    let mut completed = false;
                    if let (Some(detail_renderer), Some(pending)) =
                        (m3_detail.as_mut(), pending_detail.as_mut())
                        && pending.batch_id == batch_id
                    {
                        bytes = detail_renderer
                            .textures
                            .upload_prepared_layer(queue, &layer);
                        pending.remaining_layers = pending.remaining_layers.saturating_sub(1);
                        if pending.remaining_layers == 0 {
                            detail_renderer
                                .textures
                                .activate_detail_layers(queue, &pending.final_uniforms);
                            completed = true;
                        }
                    }
                    if completed {
                        *pending_detail = None;
                    }
                    StreamUploadOutcome::detail_layer(bytes)
                }
                StreamUploadPayload::M3TxstReady { key, decoded } => {
                    let bytes =
                        txst_cache.insert_decoded(key, decoded, device, queue, model_renderer);
                    let resolved = txst_cache.get(&key).cloned();
                    let mut rebound = false;
                    for cached in skmd_cache.iter_mut() {
                        for part in &mut cached.parts {
                            if part.pending_txst_key == Some(key) {
                                if let Some((ref bg, alpha_tested)) = resolved {
                                    part.gpu.texture_bind_group = bg.clone();
                                    part.gpu.alpha_tested = alpha_tested;
                                    rebound = true;
                                }
                                part.pending_txst_key = None;
                            }
                        }
                    }
                    if rebound {
                        let next_epoch = static_bundle_epoch.wrapping_add(1);
                        *static_bundle_epoch = if next_epoch == 0 { 1 } else { next_epoch };
                    }
                    StreamUploadOutcome::bytes_only(bytes)
                }
                _ => StreamUploadOutcome::NONE,
            }
        };

        if blocking || !streamer.is_enabled() {
            streamer.drain_all_blocking(&mut handle_payload);
        } else {
            streamer.pump_uploads(&mut handle_payload);
        }
    }

    pub(super) fn set_enhanced_fire(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        archive: &TagArchive,
        enabled: bool,
    ) {
        if enabled {
            if self.enhanced_fire.is_none() {
                let mut renderer =
                    M3EnhancedFireRenderer::new(device, self.scene_format, self.scene_size);
                let ground_layers = load_m3_ground_fire_textures(archive);
                if !ground_layers.is_empty() {
                    renderer.set_ground_fire_textures(device, queue, &ground_layers);
                }
                self.enhanced_fire = Some(renderer);
            }
        } else {
            self.enhanced_fire = None;
            self.scratch_fire_ground_cards.clear();
            self.scratch_fire_volumes.clear();
            self.scratch_fire_sparks.clear();
            self.ground_fire_birth.clear();
            self.last_ground_fire_t = None;
        }
    }

    pub(in crate::m3) fn set_point_light_shadows_enabled(&mut self, enabled: bool) {
        self.point_light_shadows_enabled = enabled;
    }

    pub(in crate::m3) fn set_ao_config(&mut self, config: GtaoConfig) {
        self.ao_config = config;
        if !config.is_enabled()
            && let Some(gtao) = self.gtao.as_mut()
        {
            gtao.release_targets();
        }
    }

    #[cfg(all(test, feature = "slow-tests"))]
    pub(in crate::m3) fn point_light_shadows_enabled(&self) -> bool {
        self.point_light_shadows_enabled
    }

    pub(super) fn grsp_count(&self) -> u32 {
        self.grsp.as_ref().map_or(0, |g| g.instances_buf.count)
    }
}
