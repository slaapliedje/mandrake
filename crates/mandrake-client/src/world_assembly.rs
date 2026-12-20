use crate::app::frame_budget::{FrameClock, GpuTimer, Lap, lap};
use crate::effects::{
    lightning_billboards, lightning_overlays, local_mirror_surfaces_from_into,
    local_non_mirror_surfaces_from_into, local_projectile_billboards_from_surfaces_into,
    local_projectile_overlays_from_surfaces_into, particle_billboards,
};
use crate::effects::{lightning_surfaces, local_surfaces_from_into};
use crate::fog::MapFog;
use crate::interface_state::InterfaceView;
use crate::lightning_draw::LightningSurfaces;
use crate::model_instances::ModelInstance;
use crate::model_instances::{
    ModelMediaDraws, ModelMeshKey, opaque_model_draws_with_bounds,
    opaque_shadow_model_draws_with_bounds, prepare_model_media, prepare_translucent_models,
    translucent_model_instances,
};
use crate::move_marker::LocalSprites;
use crate::overlays::{MoveGesture, band_rectangle_overlays, facing_gesture_arrows};
use crate::particles::ParticleField;
use crate::projectile_local::LocalProjectiles;
use crate::projectile_local::LocalSurface;
use crate::region_view::{
    SunCasterSink, billboard_in_region, frame_view_parts, mark_region_models,
    object_cell_in_region, retain_region_objects_with_sun_casters_from,
};
use crate::render_passes::{
    ModelDraw, SceneLighting, SpriteAtlases, WorldDraws, WorldFiltering, WorldLook, WorldPasses,
    WorldTargets, encode_world, finish_sprites, world_uniforms,
};
use crate::scenery_billboards::ObjectShadow;
use crate::sprite_manager::ClientSpriteManager;
use crate::ui_scale::{Sampling, UiFilter};
use crate::unit_anim::UnitAnimator;
use crate::unit_billboards::{UnitShadowCache, generate_unit_billboards_into};
use crate::world_view::{ClientRules, WorldView};
use mandrake_common::LocalRandom;
use mandrake_render::fire::{FireDistortion, FireEmber, FireShading};
use mandrake_render::water::WaterShading;
use mandrake_render::{
    BillboardRenderer, ModelMesh, ModelRenderer, ReflectionBatch, ReflectionEdge, TerrainMesh,
    TerrainRenderer, TranslucentBatch,
};
use mandrake_sim::Simulation;
use mandrake_tag::MeshTag;
use mandrake_view::view_region::{RegionView, ViewRegion};
use mandrake_view::{
    billboard::{BillboardInstance, SpritePassOrder},
    camera::Camera,
    selection,
};
use std::collections::{BTreeMap, HashMap};

struct Myth2Frame<'a> {
    v: &'a Myth2View<'a>,
    sprite_mgr: &'a ClientSpriteManager,
    region: (Option<&'a RegionView>, Option<&'a ViewRegion>),
    lightning: &'a LightningSurfaces,
    local_overlays: &'a [LocalSurface],
    local_sprites: &'a [LocalSurface],
    local_non_mirror_len: usize,
    models: &'a [ModelInstance],
    proj_config: &'a crate::lighting::projectiles::ProjectileLightingConfig,
    proj_defs: &'a HashMap<i32, mandrake_common::FourCC>,
}

#[derive(Default)]
pub(crate) struct WorldLists {
    pub(crate) objects: Vec<BillboardInstance>,
    pub(crate) local_projectiles: Vec<BillboardInstance>,
    pub(crate) lightning: Vec<BillboardInstance>,
    pub(crate) mesh_effects: Vec<BillboardInstance>,
    pub(crate) particles: Vec<BillboardInstance>,
    pub(crate) overlays: Vec<BillboardInstance>,
    pub(crate) sun_shadow_casters: Vec<BillboardInstance>,
}

pub(crate) fn assemble_world(
    rules: &ClientRules,
    camera: &Camera,
    lists: WorldLists,
) -> (Vec<BillboardInstance>, SpritePassOrder, u32) {
    let WorldLists {
        objects: mut billboards,
        local_projectiles,
        lightning,
        mesh_effects,
        particles,
        overlays,
        sun_shadow_casters,
    } = lists;
    let (first, second) = if rules.lightning_first {
        (lightning, local_projectiles)
    } else {
        (local_projectiles, lightning)
    };
    for list in [first, second, mesh_effects, particles, overlays] {
        billboards.extend(list);
    }
    let order = finish_sprites(&mut billboards, camera);
    let visible_len = billboards.len() as u32;
    if !sun_shadow_casters.is_empty() {
        billboards.extend(sun_shadow_casters);
    }
    (billboards, order, visible_len)
}

#[allow(clippy::too_many_arguments)]
fn myth2_sprites(
    f: &Myth2Frame<'_>,
    mut objects: Vec<BillboardInstance>,
    scenery_prefiltered_len: usize,
    mut sun_shadow_casters: Vec<BillboardInstance>,
    sun_caster_xz: Option<([f32; 2], [f32; 2])>,
    mut shadows: Vec<ObjectShadow>,
    caches: &mut Myth2FrameCaches,
) -> (WorldLists, Vec<ObjectShadow>) {
    let (region_view, view_region) = f.region;
    let fraction = f.v.animator.fraction();
    let aspect = f.v.size.0 as f32 / f.v.size.1 as f32;
    let media_revision = caches.media_revision;
    generate_unit_billboards_into(
        f.v.mesh_tag,
        f.v.world,
        f.v.camera,
        f.v.animator,
        f.sprite_mgr,
        f.v.size,
        f.v.interface,
        view_region,
        f.v.fire_enhanced,
        Some(f.proj_defs),
        Some(f.proj_config),
        Some(&mut caches.unit_shadows),
        media_revision,
        sun_caster_xz.map(|(min_xz, max_xz)| SunCasterSink {
            out: &mut sun_shadow_casters,
            min_xz,
            max_xz,
        }),
        &mut objects,
        Some(mandrake_sprites::unit_billboards::ShadowList {
            list: &mut shadows,
            monsters: true,
        }),
    );
    local_projectile_overlays_from_surfaces_into(
        f.local_overlays,
        f.sprite_mgr,
        f.v.camera,
        f.v.mesh_tag,
        &mut shadows,
    );
    shadows.extend(lightning_overlays(f.lightning, f.sprite_mgr, f.v.sim));
    retain_region_objects_with_sun_casters_from(
        &mut objects,
        scenery_prefiltered_len,
        view_region,
        f.v.mesh_tag,
        sun_caster_xz.map(|(min_xz, max_xz)| SunCasterSink {
            out: &mut sun_shadow_casters,
            min_xz,
            max_xz,
        }),
    );
    objects.extend(
        f.sprite_mgr
            .marker_billboards(f.v.markers, f.v.local_time, f.v.sim),
    );
    let mut overlays = Vec::new();
    if let Some(colors) = &f.sprite_mgr.interface_colors {
        if let Some(bounds) = f.v.band {
            overlays.extend(band_rectangle_overlays(bounds, colors, f.v.size));
        }
        if let Some(gesture) = f.v.gesture {
            overlays.extend(facing_gesture_arrows(gesture, f.v.world, colors));
        }
    }
    let particles = match (f.v.particles, region_view, view_region) {
        (Some(field), Some(view), Some(region)) => particle_billboards(
            field,
            f.sprite_mgr,
            f.v.sim,
            f.v.camera,
            f.v.mesh_tag,
            (view, region),
            fraction,
        ),
        _ => Vec::new(),
    };
    let local_projectiles = build_local_projectile_billboards(
        f.local_sprites,
        f.local_non_mirror_len,
        f.sprite_mgr,
        f.v.camera,
        f.v.mesh_tag,
        f.v.fire_enhanced,
        caches,
    );
    let lists = WorldLists {
        objects,
        local_projectiles,
        lightning: lightning_billboards(
            f.lightning,
            f.sprite_mgr,
            f.v.camera,
            f.v.mesh_tag,
            aspect,
            f.v.fire_enhanced,
            f.proj_config,
        ),
        mesh_effects: crate::mesh_effect_sprites::mesh_effect_billboards(
            f.sprite_mgr,
            f.v.sim,
            f.v.camera,
            f.v.mesh_tag,
            view_region,
            fraction,
            aspect,
        ),
        particles,
        overlays,
        sun_shadow_casters,
    };
    mark_region_models(
        f.models,
        view_region,
        f.sprite_mgr.scenery_objects.media.as_deref(),
        f.v.mesh_tag,
        f.v.sim.engine_stop.is_none().then_some(&f.v.sim.engine),
    );
    (lists, shadows)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalOverlays {
    InRegion,
    Whole,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Myth2Lighting<'a> {
    pub(crate) ambient_tint: [f32; 3],
    pub(crate) enabled: bool,
    pub(crate) intensity: f32,
    pub(crate) static_lights: &'a [mandrake_render::PointLight],
    pub(crate) point_shadows: bool,
    pub(crate) sun: Option<crate::lighting::DirectionalSun>,
}

pub(crate) struct Myth2View<'a> {
    pub(crate) mesh_tag: &'a MeshTag,
    pub(crate) sim: &'a Simulation,
    pub(crate) world: &'a WorldView,
    pub(crate) camera: &'a Camera,
    pub(crate) size: (u32, u32),
    pub(crate) bars: (i32, i32),
    pub(crate) animator: &'a UnitAnimator,
    pub(crate) interface: &'a InterfaceView,
    pub(crate) local_time: i32,
    pub(crate) band: Option<selection::PixelRect>,
    pub(crate) gesture: Option<&'a MoveGesture>,
    pub(crate) markers: &'a LocalSprites,
    pub(crate) particles: Option<&'a ParticleField>,
    pub(crate) local_projectiles: Option<&'a LocalProjectiles>,
    pub(crate) local_overlays: LocalOverlays,
    pub(crate) sampling: Sampling,
    pub(crate) sprite_filter: Option<UiFilter>,
    pub(crate) fog: (&'a MapFog, f32),
    pub(crate) lighting: Option<Myth2Lighting<'a>>,
    pub(crate) fire_enhanced: bool,
    pub(crate) fire_time: f32,
    pub(crate) fire_paused: bool,
    pub(crate) fire_static_lights: &'a [mandrake_render::PointLight],
    pub(crate) m3_lightmap: Option<&'a mandrake_m3_in_m2_render::M3TerrainLightmap>,
}

pub(crate) struct Myth2Gpu<'g, 'a> {
    pub(crate) device: &'g wgpu::Device,
    pub(crate) queue: &'g wgpu::Queue,
    pub(crate) terrain_renderer: &'g TerrainRenderer,
    pub(crate) terrain_mesh: &'g TerrainMesh,
    pub(crate) model_renderer: &'g ModelRenderer,
    pub(crate) billboard_renderer: &'g mut BillboardRenderer,
    pub(crate) sprite_mgr: &'g ClientSpriteManager,
    pub(crate) model_instances: &'a [ModelInstance],
    pub(crate) model_meshes: &'a BTreeMap<ModelMeshKey, ModelMesh>,
    pub(crate) category2_batch: &'g mut TranslucentBatch,
    pub(crate) reflection_batch: &'g mut ReflectionBatch,
    pub(crate) translucent_batch: &'g mut TranslucentBatch,
    pub(crate) reflection_edge: Option<&'g ReflectionEdge>,
    pub(crate) point_shadow_atlas: &'g mandrake_render::PointLightShadowAtlas,
    pub(crate) sun_shadow_map: &'g mandrake_render::SunShadowMap,
    pub(crate) fire_state: Option<&'g mut crate::fire_fx::FireFxState>,
    pub(crate) gtao: Option<&'g mandrake_render::GtaoPass>,
}

pub(crate) struct WorldFeed<'f> {
    pub(crate) rules: &'f ClientRules,
    pub(crate) camera: &'f Camera,
    pub(crate) size: (u32, u32),
    pub(crate) look: WorldLook<'f>,
    pub(crate) lists: WorldLists,
    pub(crate) shadows: Vec<ObjectShadow>,
    pub(crate) sun_shadow_bounds: Option<mandrake_render::SunShadowBounds>,
}

#[derive(Default)]
pub(crate) struct WorldModels<'a> {
    pub(crate) category2: Vec<ModelDraw<'a>>,
    pub(crate) media: Option<ModelMediaDraws<'a>>,
    pub(crate) reflections: Vec<ModelDraw<'a>>,
    pub(crate) opaque: Vec<ModelDraw<'a>>,
    pub(crate) shadow_model_bounds: Vec<crate::render_passes::ModelBoundSphere>,
    pub(crate) sun_shadow_models: Vec<ModelDraw<'a>>,
    pub(crate) sun_shadow_model_bounds: Vec<crate::render_passes::ModelBoundSphere>,
    pub(crate) translucent: Vec<ModelDraw<'a>>,
}

pub(crate) struct WorldGpu<'g> {
    pub(crate) terrain_renderer: &'g TerrainRenderer,
    pub(crate) terrain_mesh: &'g TerrainMesh,
    pub(crate) model_renderer: &'g ModelRenderer,
    pub(crate) billboard_renderer: &'g BillboardRenderer,
    pub(crate) atlases: SpriteAtlases<'g>,
    pub(crate) category2: &'g TranslucentBatch,
    pub(crate) reflections: &'g ReflectionBatch,
    pub(crate) soft_edge: Option<&'g ReflectionEdge>,
    pub(crate) translucent: &'g TranslucentBatch,
    pub(crate) device: Option<&'g wgpu::Device>,
    pub(crate) queue: Option<&'g wgpu::Queue>,
    pub(crate) point_shadow_atlas: Option<&'g mandrake_render::PointLightShadowAtlas>,
    pub(crate) sun_shadow_map: Option<&'g mandrake_render::SunShadowMap>,
    pub(crate) gtao: Option<&'g mandrake_render::GtaoPass>,
}

pub(crate) struct WorldFrame<'a> {
    pub(crate) billboards: Vec<BillboardInstance>,
    pub(crate) visible_billboard_len: u32,
    sprite_order: SpritePassOrder,
    billboard_buf: wgpu::Buffer,
    models: WorldModels<'a>,
    pub(crate) point_shadows: mandrake_render::SelectedPointShadows,
    pub(crate) sun_shadow: Option<mandrake_render::SunShadowConfig>,
}

impl<'a> WorldFrame<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        terrain_renderer: &TerrainRenderer,
        billboard_renderer: &mut BillboardRenderer,
        feed: WorldFeed<'_>,
        clock: &mut Option<FrameClock>,
        ground_height: impl Fn(f32, f32) -> f32,
        landscape: impl FnOnce(Vec<ObjectShadow>),
        models: impl FnOnce() -> WorldModels<'a>,
    ) -> Self {
        let uniforms = world_uniforms(feed.camera, feed.size, &feed.look);
        terrain_renderer.update_uniforms(queue, &uniforms);
        let point_shadows = crate::render_passes::select_world_point_shadows(
            &uniforms,
            feed.camera.target,
            feed.look.point_shadows_enabled,
            &ground_height,
        );
        let aspect = if feed.size.1 > 0 {
            feed.size.0 as f32 / feed.size.1 as f32
        } else {
            4.0 / 3.0
        };
        let sun_shadow = feed.look.sun.map(|sun| {
            let bounds = feed.sun_shadow_bounds.unwrap_or_else(|| {
                mandrake_render::sun_shadow_bounds_for_camera_with_height(
                    feed.camera,
                    aspect,
                    sun.direction(),
                    &ground_height,
                )
            });
            sun.to_sun_shadow_config_from_bounds(bounds)
        });
        let (billboards, sprite_order, visible_billboard_len) =
            assemble_world(feed.rules, feed.camera, feed.lists);
        crate::sprite_log::record(&billboards, &sprite_order, &feed.shadows);
        lap(clock, Lap::Billboards);
        landscape(feed.shadows);
        lap(clock, Lap::LandscapeUpload);
        let billboard_buf = billboard_renderer.upload_instances(device, queue, &billboards);
        let models = models();
        lap(clock, Lap::Prepare);
        Self {
            billboards,
            visible_billboard_len,
            sprite_order,
            billboard_buf,
            models,
            point_shadows,
            sun_shadow,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode(
        &self,
        gpu: &WorldGpu<'_>,
        encoder: &mut wgpu::CommandEncoder,
        targets: &WorldTargets<'_>,
        landscape: Option<&wgpu::BindGroup>,
        water: Option<&WaterShading>,
        fire: Option<&FireShading>,
        passes: WorldPasses,
        timer: Option<&GpuTimer>,
    ) {
        let reflection_draws: &[ModelDraw<'_>] = self.models.media.as_ref().map_or(
            self.models.reflections.as_slice(),
            ModelMediaDraws::reflection_instances,
        );
        let (shadow_models, shadow_model_bounds) = if self.models.opaque.is_empty()
            && passes.rule == crate::render_passes::PassRule::Tfl
        {
            (self.models.translucent.as_slice(), None)
        } else {
            let bounds = (!self.models.shadow_model_bounds.is_empty())
                .then_some(self.models.shadow_model_bounds.as_slice());
            (self.models.opaque.as_slice(), bounds)
        };
        let (sun_shadow_models, sun_shadow_model_bounds) =
            if self.sun_shadow.is_some() && passes.rule == crate::render_passes::PassRule::Myth2 {
                let bounds = (!self.models.sun_shadow_model_bounds.is_empty())
                    .then_some(self.models.sun_shadow_model_bounds.as_slice());
                (self.models.sun_shadow_models.as_slice(), bounds)
            } else {
                (shadow_models, shadow_model_bounds)
            };
        encode_world(
            encoder,
            targets,
            &WorldDraws {
                terrain_renderer: gpu.terrain_renderer,
                terrain_mesh: gpu.terrain_mesh,
                landscape,
                model_renderer: gpu.model_renderer,
                billboard_renderer: gpu.billboard_renderer,
                atlases: SpriteAtlases {
                    atlas: gpu.atlases.atlas,
                    team: gpu.atlases.team,
                },
                billboard_buf: &self.billboard_buf,
                billboards: &self.billboards,
                visible_billboard_count: self.visible_billboard_len,
                sun_shadow_billboard_range: 0..self.billboards.len() as u32,
                sprite_order: &self.sprite_order,
                category2: gpu.category2,
                category2_draws: &self.models.category2,
                reflections: gpu.reflections,
                reflection_draws,
                soft_edge: gpu.soft_edge,
                water,
                fire,
                gtao: gpu.gtao,
                device: gpu.device,
                queue: gpu.queue,
                point_shadow_atlas: gpu.point_shadow_atlas,
                point_shadows: Some(&self.point_shadows),
                sun_shadow_map: gpu.sun_shadow_map,
                sun_shadow: self.sun_shadow,
                sun_shadow_models,
                sun_shadow_model_bounds,
                shadow_models,
                shadow_model_bounds,
                opaque_models: &self.models.opaque,
                translucent: gpu.translucent,
                translucent_draws: &self.models.translucent,
            },
            passes,
            timer,
        );
    }
}

fn build_local_projectile_billboards(
    local_sprites: &[LocalSurface],
    non_mirror_len: usize,
    sprite_mgr: &ClientSpriteManager,
    camera: &Camera,
    mesh_tag: &MeshTag,
    fire_enhanced: bool,
    caches: &mut Myth2FrameCaches,
) -> Vec<BillboardInstance> {
    if local_sprites.is_empty() {
        return Vec::new();
    }
    let non_mirror = &local_sprites[..non_mirror_len];
    let mirror = &local_sprites[non_mirror_len..];
    let mut out = Vec::with_capacity(local_sprites.len());
    if !non_mirror.is_empty() {
        local_projectile_billboards_from_surfaces_into(
            non_mirror,
            sprite_mgr,
            camera,
            mesh_tag,
            fire_enhanced,
            &mut out,
        );
    }
    if !mirror.is_empty() {
        let axes_bits = caches.mirror_billboards_velocity_aligned.then(|| {
            let (r, u, f) = camera.view_axes();
            [
                r.map(f32::to_bits),
                u.map(f32::to_bits),
                f.map(f32::to_bits),
            ]
        });
        let key = MirrorBillboardsKey {
            surfaces_version: caches.mirror_surfaces_version,
            fire_enhanced,
            axes_bits,
        };
        if caches.mirror_billboards_key != Some(key) {
            caches.mirror_billboards.clear();
            let used_vel = local_projectile_billboards_from_surfaces_into(
                mirror,
                sprite_mgr,
                camera,
                mesh_tag,
                fire_enhanced,
                &mut caches.mirror_billboards,
            );
            caches.mirror_billboards_velocity_aligned = used_vel;
            let stored_axes = used_vel.then(|| {
                let (r, u, f) = camera.view_axes();
                [
                    r.map(f32::to_bits),
                    u.map(f32::to_bits),
                    f.map(f32::to_bits),
                ]
            });
            caches.mirror_billboards_key = Some(MirrorBillboardsKey {
                surfaces_version: caches.mirror_surfaces_version,
                fire_enhanced,
                axes_bits: stored_axes,
            });
        }
        out.extend_from_slice(&caches.mirror_billboards);
    }
    out
}

const DAYTIME_AMBIENT_DEDUP_RADIUS_SQ: f32 = 3.0 * 3.0;
const DAYTIME_BLAST_PROJ_DEDUP_RADIUS_SQ: f32 = 4.5 * 4.5;
const CASTER_XZ_QUANT_STEP: f32 = 2.0;

pub(crate) fn quantize_caster_xz(
    (cmin, cmax): ([f32; 2], [f32; 2]),
) -> ([i32; 4], ([f32; 2], [f32; 2])) {
    let qmin_x = (cmin[0] / CASTER_XZ_QUANT_STEP).floor() as i32;
    let qmin_z = (cmin[1] / CASTER_XZ_QUANT_STEP).floor() as i32;
    let qmax_x = (cmax[0] / CASTER_XZ_QUANT_STEP).ceil() as i32;
    let qmax_z = (cmax[1] / CASTER_XZ_QUANT_STEP).ceil() as i32;
    let key = [qmin_x, qmin_z, qmax_x, qmax_z];
    let expanded = (
        [
            qmin_x as f32 * CASTER_XZ_QUANT_STEP,
            qmin_z as f32 * CASTER_XZ_QUANT_STEP,
        ],
        [
            qmax_x as f32 * CASTER_XZ_QUANT_STEP,
            qmax_z as f32 * CASTER_XZ_QUANT_STEP,
        ],
    );
    (key, expanded)
}

pub(crate) fn compute_sun_shadow_bounds(
    camera: &Camera,
    aspect: f32,
    sun_dir: [f32; 3],
    terrain_mesh: &TerrainMesh,
    ground_height: impl Fn(f32, f32) -> f32,
) -> mandrake_render::SunShadowBounds {
    let mut bounds = mandrake_render::sun_shadow_bounds_for_camera_with_height(
        camera,
        aspect,
        sun_dir,
        ground_height,
    );
    if let Some((min_y, max_y)) = terrain_mesh.height_range_in_xz(
        bounds.ground_xz_min[0],
        bounds.ground_xz_max[0],
        bounds.ground_xz_min[1],
        bounds.ground_xz_max[1],
    ) {
        let span_half = (max_y - min_y) * 0.5;
        let mid_y = (min_y + max_y) * 0.5;
        let needed_y = (span_half + (mid_y - bounds.focus[1]).abs()).min(46.0);
        if needed_y > bounds.half_y {
            bounds.half_y = ((needed_y / 2.0).ceil() * 2.0).clamp(bounds.half_y, 46.0);
        }
    }
    bounds
}

fn light_dist_sq(light: &mandrake_render::PointLight, focus: [f32; 3]) -> f32 {
    let dx = light.pos[0] - focus[0];
    let dy = light.pos[1] - focus[1];
    let dz = light.pos[2] - focus[2];
    dx * dx + dy * dy + dz * dz
}

fn sort_lights_by_focus(lights: &mut [mandrake_render::PointLight], focus: [f32; 3]) {
    lights.sort_by(|a, b| {
        light_dist_sq(a, focus)
            .partial_cmp(&light_dist_sq(b, focus))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
}

pub(crate) fn merge_daytime_bounce_lights(
    mut lightning: Vec<mandrake_render::PointLight>,
    mut blasts: Vec<mandrake_render::PointLight>,
    mut projectiles: Vec<mandrake_render::PointLight>,
    ambient: Vec<mandrake_render::PointLight>,
    camera_focus: [f32; 3],
) -> Vec<mandrake_render::PointLight> {
    sort_lights_by_focus(&mut lightning, camera_focus);
    sort_lights_by_focus(&mut blasts, camera_focus);
    sort_lights_by_focus(&mut projectiles, camera_focus);

    let mut out = Vec::with_capacity(crate::lighting::MAX_ACTIVE_LIGHTS);
    for light in lightning {
        if out.len() >= crate::lighting::MAX_ACTIVE_LIGHTS {
            return out;
        }
        out.push(light);
    }
    let blasts_start = out.len();
    for light in blasts {
        if out.len() >= crate::lighting::MAX_ACTIVE_LIGHTS {
            return out;
        }
        out.push(light);
    }
    let blasts_end = out.len();
    for light in projectiles {
        if out.len() >= crate::lighting::MAX_ACTIVE_LIGHTS {
            return out;
        }
        let covered_by_blast = out[blasts_start..blasts_end].iter().any(|blast| {
            let dx = light.pos[0] - blast.pos[0];
            let dy = light.pos[1] - blast.pos[1];
            let dz = light.pos[2] - blast.pos[2];
            dx * dx + dy * dy + dz * dz <= DAYTIME_BLAST_PROJ_DEDUP_RADIUS_SQ
                && light.color[3] * blast.color[3] > 0.0
        });
        if !covered_by_blast {
            out.push(light);
        }
    }

    let active_count = out.len();
    for light in ambient {
        if out.len() >= crate::lighting::MAX_ACTIVE_LIGHTS {
            break;
        }
        let overlapped = out[..active_count].iter().any(|active| {
            let dx = light.pos[0] - active.pos[0];
            let dy = light.pos[1] - active.pos[1];
            let dz = light.pos[2] - active.pos[2];
            dx * dx + dy * dy + dz * dz <= DAYTIME_AMBIENT_DEDUP_RADIUS_SQ
                && light.color[3] * active.color[3] > 0.0
        });
        if !overlapped {
            out.push(light);
        }
    }
    out
}

pub(crate) fn merge_night_enhanced_lights(
    lightning: Vec<mandrake_render::PointLight>,
    blasts: Vec<mandrake_render::PointLight>,
    projectiles: Vec<mandrake_render::PointLight>,
    ambient: Vec<mandrake_render::PointLight>,
    local_only: Vec<mandrake_render::PointLight>,
    camera_focus: [f32; 3],
) -> Vec<mandrake_render::PointLight> {
    let mut out =
        merge_daytime_bounce_lights(lightning, blasts, projectiles, ambient, camera_focus);
    let remaining = crate::lighting::MAX_ACTIVE_LIGHTS.saturating_sub(out.len());
    if remaining > 0 && !local_only.is_empty() {
        let dedup_local = crate::fire_fx::deduplicate_legacy_scene_lights(local_only, &out);
        out.extend(dedup_local.into_iter().take(remaining));
    }
    out
}

fn combined_scenery_lights(
    static_lights: &[mandrake_render::PointLight],
    scenery_shadows: &[ObjectShadow],
    sim: &Simulation,
    frame: mandrake_view::model_surfaces::WorldFrame,
) -> Vec<mandrake_render::PointLight> {
    let mut lights = Vec::with_capacity(static_lights.len());
    lights.extend_from_slice(static_lights);
    crate::lighting::extract_torch_lights_into(scenery_shadows, sim, frame, &mut lights);
    lights
}

#[derive(Default)]
pub(crate) struct StaticSceneryIndex {
    cell_height: i32,
    row_offsets: Vec<u32>,
    entries: Vec<(i16, u32)>,
    always_visible: Vec<u32>,
    out_of_bounds: Vec<(i32, i32, u32)>,
}

impl StaticSceneryIndex {
    pub(crate) fn build(
        billboards: &[BillboardInstance],
        cell_width: u16,
        cell_height: u16,
    ) -> Self {
        use mandrake_view::billboard::{
            BILLBOARD_FLAG_CONNECTOR, BILLBOARD_FLAG_FACING_ARROW, BILLBOARD_FLAG_SCREEN_OVERLAY,
        };
        let ch = i32::from(cell_height);
        let frame = mandrake_view::model_surfaces::WorldFrame::new(cell_width, cell_height);
        let mut counts = vec![0u32; ch as usize];
        let mut always_visible = Vec::new();
        let mut out_of_bounds = Vec::new();
        let mut in_bounds_count = 0usize;

        for (i, b) in billboards.iter().enumerate() {
            if b.flags
                & (BILLBOARD_FLAG_CONNECTOR
                    | BILLBOARD_FLAG_FACING_ARROW
                    | BILLBOARD_FLAG_SCREEN_OVERLAY)
                != 0
            {
                always_visible.push(i as u32);
                continue;
            }
            let e = frame.to_engine(b.position);
            let col = e[0].floor() as i32 >> 9;
            let row = e[1].floor() as i32 >> 9;
            if row >= 0 && row < ch && i16::try_from(col).is_ok() {
                counts[row as usize] += 1;
                in_bounds_count += 1;
            } else {
                out_of_bounds.push((col, row, i as u32));
            }
        }

        let mut row_offsets = Vec::with_capacity(ch as usize + 1);
        let mut running = 0u32;
        for &c in &counts {
            row_offsets.push(running);
            running += c;
        }
        row_offsets.push(running);

        let mut cursor = row_offsets[..ch as usize].to_vec();
        let mut entries = vec![(0i16, 0u32); in_bounds_count];
        for (i, b) in billboards.iter().enumerate() {
            if b.flags
                & (BILLBOARD_FLAG_CONNECTOR
                    | BILLBOARD_FLAG_FACING_ARROW
                    | BILLBOARD_FLAG_SCREEN_OVERLAY)
                != 0
            {
                continue;
            }
            let e = frame.to_engine(b.position);
            let col = e[0].floor() as i32 >> 9;
            let row = e[1].floor() as i32 >> 9;
            if row >= 0
                && row < ch
                && let Ok(col16) = i16::try_from(col)
            {
                let pos = cursor[row as usize] as usize;
                entries[pos] = (col16, i as u32);
                cursor[row as usize] += 1;
            }
        }

        Self {
            cell_height: ch,
            row_offsets,
            entries,
            always_visible,
            out_of_bounds,
        }
    }

    pub(crate) fn collect_visible_indices(&self, region: &ViewRegion, out: &mut Vec<u32>) {
        out.clear();
        out.extend_from_slice(&self.always_visible);
        if self.cell_height > 0 && !self.row_offsets.is_empty() {
            let r0 = region.first_row.max(0);
            let r1 = region.last_row.min(self.cell_height);
            for row in r0..r1 {
                let Some((first, last)) = region.span(row) else {
                    continue;
                };
                let start = self.row_offsets[row as usize] as usize;
                let end = self.row_offsets[row as usize + 1] as usize;
                for &(col, idx) in &self.entries[start..end] {
                    if col >= first && col <= last {
                        out.push(idx);
                    }
                }
            }
        }
        for &(col, row, idx) in &self.out_of_bounds {
            if object_cell_in_region(region, col, row) {
                out.push(idx);
            }
        }
        out.sort_unstable();
    }

    pub(crate) fn collect_rect_indices(
        &self,
        min_col: i32,
        max_col: i32,
        min_row: i32,
        max_row: i32,
        out: &mut Vec<u32>,
    ) {
        out.clear();
        if min_col > max_col || min_row > max_row {
            return;
        }
        if self.cell_height > 0 && !self.row_offsets.is_empty() {
            let r0 = min_row.max(0);
            let r1 = (max_row + 1).min(self.cell_height);
            for row in r0..r1 {
                let start = self.row_offsets[row as usize] as usize;
                let end = self.row_offsets[row as usize + 1] as usize;
                for &(col, idx) in &self.entries[start..end] {
                    let c = i32::from(col);
                    if c >= min_col && c <= max_col {
                        out.push(idx);
                    }
                }
            }
        }
        for &(col, row, idx) in &self.out_of_bounds {
            if col >= min_col && col <= max_col && row >= min_row && row <= max_row {
                out.push(idx);
            }
        }
        out.sort_unstable();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ViewRegionCacheKey {
    target: [u32; 3],
    distance: u32,
    yaw: u32,
    pitch: u32,
    fov_y: u32,
    principal_offset_y: u32,
    near: u32,
    far: u32,
    size: (u32, u32),
    bars: (i32, i32),
    local_time: i32,
    sim_tick: u32,
    media_ptr: usize,
    media_revision: u64,
    mesh_id: mandrake_common::FourCC,
}

impl ViewRegionCacheKey {
    #[allow(clippy::too_many_arguments)]
    fn of(
        camera: &Camera,
        mesh_tag: &MeshTag,
        media_ptr: usize,
        media_revision: u64,
        size: (u32, u32),
        bars: (i32, i32),
        local_time: i32,
        sim_tick: u32,
    ) -> Self {
        Self {
            target: camera.target.map(f32::to_bits),
            distance: camera.distance.to_bits(),
            yaw: camera.yaw.to_bits(),
            pitch: camera.pitch.to_bits(),
            fov_y: camera.fov_y.to_bits(),
            principal_offset_y: camera.principal_offset_y.to_bits(),
            near: camera.near.to_bits(),
            far: camera.far.to_bits(),
            size,
            bars,
            local_time,
            sim_tick,
            media_ptr,
            media_revision,
            mesh_id: mesh_tag.mesh_id,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MirrorSurfacesKey {
    local_ptr: usize,
    local_gen: u64,
    sim_tick: u32,
    mirrors_len: usize,
    media_ptr: usize,
    media_revision: u64,
    half_tick_shape: bool,
    fraction: Option<i32>,
    eye: Option<[i32; 3]>,
    region_version: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MirrorBillboardsKey {
    surfaces_version: u64,
    fire_enhanced: bool,
    axes_bits: Option<[[u32; 3]; 3]>,
}

#[derive(Default)]
pub(crate) struct Myth2FrameCaches {
    view_region_key: Option<ViewRegionCacheKey>,
    pub(crate) view_region_version: u64,
    view_region: Option<(RegionView, ViewRegion)>,
    visible_static_key: Option<(u64, u64, u64)>,
    visible_static: Vec<BillboardInstance>,
    visible_indices_scratch: Vec<u32>,
    offscreen_sun_rect_key: Option<(u64, u64, [i32; 4])>,
    offscreen_sun_rect_indices: Vec<u32>,
    offscreen_sun_static_key: Option<(u64, u64, u64, [i32; 4])>,
    offscreen_sun_static: Vec<BillboardInstance>,
    offscreen_sun_indices_scratch: Vec<u32>,
    #[cfg(test)]
    offscreen_sun_rect_rebuilds: usize,
    local_surfaces_scratch: Vec<LocalSurface>,
    local_overlays_scratch: Vec<LocalSurface>,
    mirror_surfaces_key: Option<MirrorSurfacesKey>,
    mirror_surfaces_version: u64,
    mirror_surfaces: Vec<LocalSurface>,
    mirror_billboards_key: Option<MirrorBillboardsKey>,
    mirror_billboards_velocity_aligned: bool,
    mirror_billboards: Vec<BillboardInstance>,
    unit_shadows: UnitShadowCache,
    proj_defs_scratch: HashMap<i32, mandrake_common::FourCC>,
    pub(crate) media_revision: u64,
}

impl Myth2FrameCaches {
    pub(crate) fn invalidate_sprites(&mut self) {
        self.visible_static_key = None;
        self.offscreen_sun_rect_key = None;
        self.offscreen_sun_static_key = None;
        self.mirror_surfaces_key = None;
        self.mirror_billboards_key = None;
        self.unit_shadows = UnitShadowCache::default();
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_view_parts(
        &mut self,
        camera: &Camera,
        mesh_tag: &MeshTag,
        map_media: Option<&crate::media::MapMedia>,
        size: (u32, u32),
        bars: (i32, i32),
        local_time: i32,
        sim_tick: u32,
    ) -> Option<(RegionView, ViewRegion)> {
        let media_ptr = map_media.map_or(0, |m| m as *const _ as usize);
        let key = ViewRegionCacheKey::of(
            camera,
            mesh_tag,
            media_ptr,
            self.media_revision,
            size,
            bars,
            local_time,
            sim_tick,
        );
        if self.view_region_key != Some(key) {
            self.view_region =
                frame_view_parts(camera, mesh_tag, map_media, size, bars, local_time);
            self.view_region_key = Some(key);
            self.view_region_version = self.view_region_version.wrapping_add(1);
        }
        self.view_region.clone()
    }

    fn visible_static_billboards<'a>(
        &'a mut self,
        static_all: &[BillboardInstance],
        static_index: &StaticSceneryIndex,
        static_gen: u64,
        static_ripples_gen: u64,
        region: &ViewRegion,
    ) -> &'a [BillboardInstance] {
        let key = (self.view_region_version, static_gen, static_ripples_gen);
        if self.visible_static_key != Some(key) {
            static_index.collect_visible_indices(region, &mut self.visible_indices_scratch);
            self.visible_static.clear();
            self.visible_static
                .reserve(self.visible_indices_scratch.len());
            for &idx in &self.visible_indices_scratch {
                self.visible_static.push(static_all[idx as usize]);
            }
            self.visible_static_key = Some(key);
        }
        &self.visible_static
    }

    #[allow(clippy::too_many_arguments)]
    fn offscreen_sun_static_billboards<'a>(
        &'a mut self,
        static_all: &[BillboardInstance],
        static_index: &StaticSceneryIndex,
        static_gen: u64,
        static_ripples_gen: u64,
        region: &ViewRegion,
        world_frame: mandrake_view::model_surfaces::WorldFrame,
        caster_xz: ([f32; 2], [f32; 2]),
    ) -> &'a [BillboardInstance] {
        let (quant_key, (qmin, qmax)) = quantize_caster_xz(caster_xz);
        let vis_key = (self.view_region_version, static_gen, static_ripples_gen);
        let rect_key = (static_gen, static_ripples_gen, quant_key);
        if self.offscreen_sun_rect_key != Some(rect_key) {
            let min_col = (world_frame.half_width - qmax[0]).floor() as i32 - 1;
            let max_col = (world_frame.half_width - qmin[0]).floor() as i32 + 1;
            let min_row = (qmin[1] + world_frame.half_height).floor() as i32 - 1;
            let max_row = (qmax[1] + world_frame.half_height).floor() as i32 + 1;
            static_index.collect_rect_indices(
                min_col,
                max_col,
                min_row,
                max_row,
                &mut self.offscreen_sun_indices_scratch,
            );
            self.offscreen_sun_rect_indices.clear();
            for &idx in &self.offscreen_sun_indices_scratch {
                let b = static_all[idx as usize];
                if mandrake_render::is_sun_shadow_caster_billboard(&b)
                    && b.position[0] >= qmin[0]
                    && b.position[0] <= qmax[0]
                    && b.position[2] >= qmin[1]
                    && b.position[2] <= qmax[1]
                {
                    self.offscreen_sun_rect_indices.push(idx);
                }
            }
            self.offscreen_sun_rect_key = Some(rect_key);
            #[cfg(test)]
            {
                self.offscreen_sun_rect_rebuilds += 1;
            }
        }
        let key = (vis_key.0, vis_key.1, vis_key.2, quant_key);
        if self.offscreen_sun_static_key != Some(key) {
            if self.visible_static_key != Some(vis_key) {
                static_index.collect_visible_indices(region, &mut self.visible_indices_scratch);
            }
            self.offscreen_sun_static.clear();
            let vis = &self.visible_indices_scratch;
            let mut vi = 0usize;
            for &idx in &self.offscreen_sun_rect_indices {
                while vi < vis.len() && vis[vi] < idx {
                    vi += 1;
                }
                if vi < vis.len() && vis[vi] == idx {
                    continue;
                }
                self.offscreen_sun_static.push(static_all[idx as usize]);
            }
            self.offscreen_sun_static_key = Some(key);
        }
        &self.offscreen_sun_static
    }
}

pub(crate) enum FrameScenery<'a> {
    Direct(Vec<BillboardInstance>, Vec<ObjectShadow>),
    Staged {
        static_all: &'a [BillboardInstance],
        static_index: &'a StaticSceneryIndex,
        static_gen: u64,
        static_ripples_gen: u64,
        dynamic_billboards: &'a [BillboardInstance],
        dynamic_shadows: &'a [ObjectShadow],
        scratch: Vec<BillboardInstance>,
    },
}

pub(crate) struct Myth2World<'a> {
    pub(crate) region_view: Option<RegionView>,
    pub(crate) view_region: Option<ViewRegion>,
    pub(crate) frame: WorldFrame<'a>,
    pub(crate) fire_embers: Vec<FireEmber>,
    pub(crate) fire_distortions: Vec<FireDistortion>,
}

impl<'a> Myth2World<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        v: &Myth2View<'_>,
        gpu: &mut Myth2Gpu<'_, 'a>,
        scenery: FrameScenery<'_>,
        caches: &mut Myth2FrameCaches,
        lightning_random: &mut LocalRandom,
        clock: &mut Option<FrameClock>,
        landscape: impl FnOnce(Vec<ObjectShadow>),
    ) -> Self {
        let sprite_mgr = gpu.sprite_mgr;
        let (region_view, view_region) = caches
            .resolve_view_parts(
                v.camera,
                v.mesh_tag,
                sprite_mgr.scenery_objects.media.as_deref(),
                v.size,
                v.bars,
                v.local_time,
                v.sim.current_tick,
            )
            .unzip();
        let aspect = if v.size.1 > 0 {
            v.size.0 as f32 / v.size.1 as f32
        } else {
            4.0 / 3.0
        };
        let half_w = f32::from(v.mesh_tag.cell_width) * 0.5;
        let half_d = f32::from(v.mesh_tag.cell_height) * 0.5;
        let sun_shadow_info = if v.m3_lightmap.is_some() {
            None
        } else {
            v.lighting.and_then(|l| l.sun).map(|sun| {
                let sun_dir = sun.direction();
                let bounds = compute_sun_shadow_bounds(
                    v.camera,
                    aspect,
                    sun_dir,
                    gpu.terrain_mesh,
                    |x, z| v.mesh_tag.terrain_height_at(half_w - x, z + half_d),
                );
                let cfg = sun.to_sun_shadow_config_from_bounds(bounds);
                let caster_xz = bounds.caster_xz_bounds(sun_dir);
                (bounds, cfg, caster_xz)
            })
        };
        let sun_caster_xz = sun_shadow_info.map(|(_, _, xz)| xz);
        let mut offscreen_sun_casters = Vec::new();
        let (scenery_billboards, scenery_prefiltered_len, scenery_shadows) = match scenery {
            FrameScenery::Direct(billboards, shadows) => (billboards, 0, shadows),
            FrameScenery::Staged {
                static_all,
                static_index,
                static_gen,
                static_ripples_gen,
                dynamic_billboards,
                dynamic_shadows,
                mut scratch,
            } => {
                scratch.clear();
                let prefiltered_len = if let Some(region) = view_region.as_ref() {
                    let vis_static = caches.visible_static_billboards(
                        static_all,
                        static_index,
                        static_gen,
                        static_ripples_gen,
                        region,
                    );
                    scratch.extend_from_slice(vis_static);
                    let world_frame = mandrake_view::model_surfaces::WorldFrame::new(
                        v.mesh_tag.cell_width,
                        v.mesh_tag.cell_height,
                    );
                    if let Some(caster_xz) = sun_caster_xz {
                        let off_static = caches.offscreen_sun_static_billboards(
                            static_all,
                            static_index,
                            static_gen,
                            static_ripples_gen,
                            region,
                            world_frame,
                            caster_xz,
                        );
                        offscreen_sun_casters.extend_from_slice(off_static);
                    }
                    for b in dynamic_billboards {
                        if billboard_in_region(b, region, &world_frame) {
                            scratch.push(*b);
                        } else if let Some((cmin, cmax)) = sun_caster_xz
                            && mandrake_render::is_sun_shadow_caster_billboard(b)
                            && b.position[0] >= cmin[0]
                            && b.position[0] <= cmax[0]
                            && b.position[2] >= cmin[1]
                            && b.position[2] <= cmax[1]
                        {
                            offscreen_sun_casters.push(*b);
                        }
                    }
                    scratch.len()
                } else {
                    scratch.extend_from_slice(static_all);
                    scratch.extend_from_slice(dynamic_billboards);
                    0
                };
                (scratch, prefiltered_len, dynamic_shadows.to_vec())
            }
        };
        let mut local_sprites = std::mem::take(&mut caches.local_surfaces_scratch);
        local_sprites.clear();
        let mut local_non_mirror_len = 0usize;
        if let Some(local) = v.local_projectiles {
            let fraction = v.animator.fraction();
            local_non_mirror_surfaces_from_into(
                local,
                sprite_mgr,
                v.sim,
                (v.camera, v.mesh_tag),
                view_region.as_ref(),
                fraction,
                &mut local_sprites,
            );
            local_non_mirror_len = local_sprites.len();
            let traits = local.mirror_surface_traits(&v.sim.engine.fire.groups);
            if traits.has_mirrors {
                let media_ptr = sprite_mgr
                    .scenery_objects
                    .media
                    .as_deref()
                    .map_or(0, |m| m as *const _ as usize);
                let eye = traits.depends_on_eye.then(|| {
                    let frame = mandrake_view::model_surfaces::WorldFrame::new(
                        v.mesh_tag.cell_width,
                        v.mesh_tag.cell_height,
                    );
                    frame.to_engine(v.camera.eye_position()).map(|c| c as i32)
                });
                let key = MirrorSurfacesKey {
                    local_ptr: local as *const LocalProjectiles as usize,
                    local_gen: local.generation(),
                    sim_tick: v.sim.current_tick,
                    mirrors_len: v.sim.engine.fire.groups.len(),
                    media_ptr,
                    media_revision: caches.media_revision,
                    half_tick_shape: crate::object_history::shows_history_shape(fraction),
                    fraction: traits.varies_with_fraction.then_some(fraction),
                    eye,
                    region_version: (traits.uses_region && view_region.is_some())
                        .then_some(caches.view_region_version),
                };
                if caches.mirror_surfaces_key != Some(key) {
                    caches.mirror_surfaces.clear();
                    local_mirror_surfaces_from_into(
                        local,
                        sprite_mgr,
                        v.sim,
                        (v.camera, v.mesh_tag),
                        view_region.as_ref(),
                        fraction,
                        &mut caches.mirror_surfaces,
                    );
                    caches.mirror_surfaces_key = Some(key);
                    caches.mirror_surfaces_version = caches.mirror_surfaces_version.wrapping_add(1);
                }
                local_sprites.extend_from_slice(&caches.mirror_surfaces);
            }
        }
        let mut local_overlays_buf = std::mem::take(&mut caches.local_overlays_scratch);
        local_overlays_buf.clear();
        let has_whole_overlays = match v.local_overlays {
            LocalOverlays::InRegion => false,
            LocalOverlays::Whole if sprite_mgr.local_projectile_sprites.has_overlays() => {
                if let Some(local) = v.local_projectiles {
                    local_surfaces_from_into(
                        local,
                        sprite_mgr,
                        v.sim,
                        (v.camera, v.mesh_tag),
                        None,
                        v.animator.fraction(),
                        &mut local_overlays_buf,
                    );
                }
                true
            }
            LocalOverlays::Whole => true,
        };
        let local_overlays_slice: &[LocalSurface] = if has_whole_overlays {
            &local_overlays_buf
        } else {
            &local_sprites
        };
        let lightning = lightning_surfaces(
            sprite_mgr,
            v.sim,
            v.mesh_tag,
            view_region.as_ref(),
            lightning_random,
        );
        let scenery_lights = if v.fire_enhanced || v.lighting.is_some_and(|l| l.enabled) {
            let static_lights = if v.fire_enhanced && !v.fire_static_lights.is_empty() {
                v.fire_static_lights
            } else {
                v.lighting.map_or(v.fire_static_lights, |l| l.static_lights)
            };
            combined_scenery_lights(
                static_lights,
                &scenery_shadows,
                v.sim,
                mandrake_view::model_surfaces::WorldFrame::new(
                    v.mesh_tag.cell_width,
                    v.mesh_tag.cell_height,
                ),
            )
        } else {
            Vec::new()
        };
        let proj_config = gpu.fire_state.as_deref().map_or_else(
            || {
                std::sync::Arc::clone(
                    &crate::lighting::projectiles::DEFAULT_PROJECTILE_LIGHTING_CONFIG,
                )
            },
            |s| std::sync::Arc::clone(s.projectile_lighting()),
        );
        let pulse_enabled =
            v.fire_enhanced || v.lighting.is_some_and(|l| l.enabled || l.point_shadows);
        let mut fallback_fire_state = crate::fire_fx::FireFxState::default();
        let ambient_pulse = if pulse_enabled {
            let state = gpu
                .fire_state
                .as_deref_mut()
                .unwrap_or(&mut fallback_fire_state);
            state.sync_and_sample_ambient_pulse(
                v.sim,
                (v.mesh_tag.cell_width, v.mesh_tag.cell_height),
                v.animator.fraction(),
            )
        } else {
            None
        };
        let base_enabled = v.lighting.is_some_and(|l| l.enabled);
        let base_ambient = v.lighting.map_or([1.0, 1.0, 1.0], |l| l.ambient_tint);
        let base_intensity = v
            .lighting
            .map_or(crate::lighting::DEFAULT_LIGHT_INTENSITY, |l| l.intensity);
        let resolved_ambient =
            crate::lighting::apply_ambient_pulse(base_ambient, base_enabled, ambient_pulse);
        let effective_light_env = crate::fire_fx::FireLightEnvironment::from_scene_blended(
            (resolved_ambient.ambient_blend > 0.0).then_some((
                resolved_ambient.ambient_tint,
                resolved_ambient.ambient_blend,
                base_intensity,
            )),
            &v.mesh_tag.landscape_shading,
        );
        let (mut fire_lights, fire_embers, fire_distortions, night_fx_lights) = if v.fire_enhanced {
            let state = gpu
                .fire_state
                .as_deref_mut()
                .unwrap_or(&mut fallback_fire_state);
            let fx = crate::fire_fx::collect_fire_effects(
                state,
                &local_sprites,
                &v.world.objects,
                v.sim,
                (v.mesh_tag.cell_width, v.mesh_tag.cell_height),
                &scenery_lights,
                v.camera.target,
                v.fire_time,
                v.animator.fraction(),
                v.fire_paused,
                effective_light_env,
            );
            if !base_enabled {
                let frame = mandrake_view::model_surfaces::WorldFrame::new(
                    v.mesh_tag.cell_width,
                    v.mesh_tag.cell_height,
                );
                let scale = if resolved_ambient.ambient_blend > 0.0 {
                    crate::lighting::LightScaleMode::Blended {
                        blend: resolved_ambient.ambient_blend,
                        map_intensity: base_intensity,
                    }
                } else {
                    crate::lighting::LightScaleMode::Daytime
                };
                let lightning_lights = crate::lighting::collect_lightning_lights(
                    v.sim,
                    frame,
                    scale,
                    v.fire_time,
                    &proj_config,
                );
                let projectile_lights = crate::lighting::collect_configured_projectile_lights(
                    v.sim,
                    &v.world.objects,
                    frame,
                    scale,
                    v.fire_time,
                    &proj_config,
                );
                let day_lights = merge_daytime_bounce_lights(
                    lightning_lights,
                    fx.blast_lights,
                    projectile_lights,
                    fx.ambient_lights,
                    v.camera.target,
                );
                (day_lights, fx.embers, fx.distortions, None)
            } else {
                (
                    Vec::new(),
                    fx.embers,
                    fx.distortions,
                    Some((fx.blast_lights, fx.ambient_lights)),
                )
            }
        } else {
            (Vec::new(), Vec::new(), Vec::new(), None)
        };
        let lights = match v.lighting {
            Some(l) if l.enabled => {
                let frame = mandrake_view::model_surfaces::WorldFrame::new(
                    v.mesh_tag.cell_width,
                    v.mesh_tag.cell_height,
                );
                let scale = crate::lighting::LightScaleMode::Night(l.intensity);
                let lightning_lights = crate::lighting::collect_lightning_lights(
                    v.sim,
                    frame,
                    scale,
                    v.fire_time,
                    &proj_config,
                );
                let projectile_lights = crate::lighting::collect_configured_projectile_lights(
                    v.sim,
                    &v.world.objects,
                    frame,
                    scale,
                    v.fire_time,
                    &proj_config,
                );
                if let Some((blast_lights, ambient_lights)) = night_fx_lights {
                    let local_only = crate::lighting::collect_scene_lights(
                        &local_sprites,
                        sprite_mgr,
                        v.mesh_tag,
                        v.camera.target,
                        &[],
                        l.intensity,
                        Some(&proj_config),
                    );
                    merge_night_enhanced_lights(
                        lightning_lights,
                        blast_lights,
                        projectile_lights,
                        ambient_lights,
                        local_only,
                        v.camera.target,
                    )
                } else {
                    let state = gpu
                        .fire_state
                        .as_deref_mut()
                        .unwrap_or(&mut fallback_fire_state);
                    let blast_lights = crate::fire_fx::collect_blast_lights(
                        state,
                        v.sim,
                        (v.mesh_tag.cell_width, v.mesh_tag.cell_height),
                        v.camera.target,
                        v.fire_time,
                        v.animator.fraction(),
                        effective_light_env,
                    );
                    let mut merged = merge_daytime_bounce_lights(
                        lightning_lights,
                        blast_lights,
                        projectile_lights,
                        Vec::new(),
                        v.camera.target,
                    );
                    let remaining = crate::lighting::MAX_ACTIVE_LIGHTS.saturating_sub(merged.len());
                    if remaining > 0 {
                        let rest = crate::lighting::collect_scene_lights(
                            &local_sprites,
                            sprite_mgr,
                            v.mesh_tag,
                            v.camera.target,
                            &scenery_lights,
                            l.intensity,
                            Some(&proj_config),
                        );
                        merged.extend(rest.into_iter().take(remaining));
                    }
                    merged
                }
            }
            _ if !v.fire_enhanced
                && (resolved_ambient.ambient_blend > 0.0
                    || v.lighting.is_some_and(|l| l.point_shadows)) =>
            {
                let frame = mandrake_view::model_surfaces::WorldFrame::new(
                    v.mesh_tag.cell_width,
                    v.mesh_tag.cell_height,
                );
                let scale = if resolved_ambient.ambient_blend > 0.0 {
                    crate::lighting::LightScaleMode::Blended {
                        blend: resolved_ambient.ambient_blend,
                        map_intensity: base_intensity,
                    }
                } else {
                    crate::lighting::LightScaleMode::Daytime
                };
                let state = gpu
                    .fire_state
                    .as_deref_mut()
                    .unwrap_or(&mut fallback_fire_state);
                let lightning_lights = crate::lighting::collect_lightning_lights(
                    v.sim,
                    frame,
                    scale,
                    v.fire_time,
                    &proj_config,
                );
                let blast_lights = crate::fire_fx::collect_blast_lights(
                    state,
                    v.sim,
                    (v.mesh_tag.cell_width, v.mesh_tag.cell_height),
                    v.camera.target,
                    v.fire_time,
                    v.animator.fraction(),
                    effective_light_env,
                );
                let projectile_lights = crate::lighting::collect_configured_projectile_lights(
                    v.sim,
                    &v.world.objects,
                    frame,
                    scale,
                    v.fire_time,
                    &proj_config,
                );
                fire_lights = merge_daytime_bounce_lights(
                    lightning_lights,
                    blast_lights,
                    projectile_lights,
                    Vec::new(),
                    v.camera.target,
                );
                Vec::new()
            }
            _ => Vec::new(),
        };
        let scene_lighting = if v.lighting.is_some() || resolved_ambient.ambient_blend > 0.0 {
            Some(SceneLighting {
                ambient_tint: resolved_ambient.ambient_tint,
                ambient_blend: resolved_ambient.ambient_blend,
                lights: &lights,
            })
        } else {
            None
        };
        let look = WorldLook {
            filtering: WorldFiltering::Myth2 {
                sampling: v.sampling,
                sprite_filter: v.sprite_filter,
            },
            fog: Some(v.fog),
            lighting: scene_lighting,
            fire_lights: &fire_lights,
            point_shadows_enabled: v.lighting.is_some_and(|l| l.point_shadows),
            sun: v.lighting.and_then(|l| l.sun),
        };
        let mut proj_defs = std::mem::take(&mut caches.proj_defs_scratch);
        proj_defs.clear();
        if v.fire_enhanced {
            for p in v.sim.projectiles_in_flight() {
                proj_defs.insert(p.object, p.definition);
            }
        }
        let (mut lists, shadows) = myth2_sprites(
            &Myth2Frame {
                v,
                sprite_mgr,
                region: (region_view.as_ref(), view_region.as_ref()),
                lightning: &lightning,
                local_overlays: local_overlays_slice,
                local_sprites: &local_sprites,
                local_non_mirror_len,
                models: gpu.model_instances,
                proj_config: &proj_config,
                proj_defs: &proj_defs,
            },
            scenery_billboards,
            scenery_prefiltered_len,
            offscreen_sun_casters,
            sun_caster_xz,
            scenery_shadows,
            caches,
        );
        if let Some(lm) = v.m3_lightmap {
            lm.tint_world_billboards(&mut lists.objects);
            lm.tint_world_billboards(&mut lists.local_projectiles);
            lm.tint_world_billboards(&mut lists.particles);
        }
        proj_defs.clear();
        caches.proj_defs_scratch = proj_defs;
        local_sprites.clear();
        caches.local_surfaces_scratch = local_sprites;
        local_overlays_buf.clear();
        caches.local_overlays_scratch = local_overlays_buf;
        let feed = WorldFeed {
            rules: &ClientRules::MYTH2,
            camera: v.camera,
            size: v.size,
            look,
            lists,
            shadows,
            sun_shadow_bounds: sun_shadow_info.map(|(b, _, _)| b),
        };
        let models = || {
            let mut media = prepare_model_media(
                gpu.device,
                gpu.queue,
                gpu.model_renderer,
                gpu.category2_batch,
                gpu.reflection_batch,
                gpu.model_instances,
                gpu.model_meshes,
                v.camera,
                sprite_mgr.scenery_objects.media.as_deref(),
                v.mesh_tag,
                v.local_time,
                view_region.as_ref(),
            );
            let translucent_models =
                translucent_model_instances(gpu.model_instances, gpu.model_meshes);
            let translucent = prepare_translucent_models(
                gpu.device,
                gpu.queue,
                gpu.translucent_batch,
                &translucent_models,
                v.camera,
                v.size.0 as f32 / v.size.1 as f32,
            );
            let (opaque, shadow_model_bounds) =
                opaque_model_draws_with_bounds(gpu.model_instances, gpu.model_meshes);
            let (sun_shadow_models, sun_shadow_model_bounds) = match sun_shadow_info {
                Some((_, sun_cfg, _)) => {
                    let frustum = mandrake_render::SunShadowFrustum::build_with_map_size(
                        &sun_cfg,
                        gpu.sun_shadow_map.map_size(),
                    );
                    opaque_shadow_model_draws_with_bounds(
                        gpu.model_instances,
                        gpu.model_meshes,
                        &frustum,
                    )
                }
                None => (Vec::new(), Vec::new()),
            };
            WorldModels {
                category2: std::mem::take(&mut media.category2),
                media: Some(media),
                reflections: Vec::new(),
                opaque,
                shadow_model_bounds,
                sun_shadow_models,
                sun_shadow_model_bounds,
                translucent,
            }
        };
        let mesh_tag = v.mesh_tag;
        let frame = WorldFrame::prepare(
            gpu.device,
            gpu.queue,
            gpu.terrain_renderer,
            gpu.billboard_renderer,
            feed,
            clock,
            |x, z| mesh_tag.terrain_height_at(half_w - x, z + half_d),
            landscape,
            models,
        );
        Self {
            region_view,
            view_region,
            frame,
            fire_embers,
            fire_distortions,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode(
        &self,
        gpu: &Myth2Gpu<'_, '_>,
        encoder: &mut wgpu::CommandEncoder,
        targets: &WorldTargets<'_>,
        landscape: Option<&wgpu::BindGroup>,
        water: Option<&WaterShading>,
        fire: Option<&FireShading>,
        passes: WorldPasses,
        timer: Option<&GpuTimer>,
    ) {
        let sprite_mgr = gpu.sprite_mgr;
        self.frame.encode(
            &WorldGpu {
                terrain_renderer: gpu.terrain_renderer,
                terrain_mesh: gpu.terrain_mesh,
                model_renderer: gpu.model_renderer,
                billboard_renderer: gpu.billboard_renderer,
                atlases: SpriteAtlases {
                    atlas: texture_atlas(&*sprite_mgr.atlas),
                    team: sprite_mgr.team_cache_atlas.as_deref().map(texture_atlas),
                },
                category2: gpu.category2_batch,
                reflections: gpu.reflection_batch,
                soft_edge: gpu.reflection_edge,
                translucent: gpu.translucent_batch,
                device: Some(gpu.device),
                queue: Some(gpu.queue),
                point_shadow_atlas: Some(gpu.point_shadow_atlas),
                sun_shadow_map: Some(gpu.sun_shadow_map),
                gtao: gpu.gtao,
            },
            encoder,
            targets,
            landscape,
            water,
            fire,
            passes,
            timer,
        );
    }

    pub(crate) fn encode_with_m3(
        &self,
        gpu: &Myth2Gpu<'_, '_>,
        m3_gpu: &mandrake_m3_in_m2_render::M3InM2Gpu,
        encoder: &mut wgpu::CommandEncoder,
        targets: &WorldTargets<'_>,
        fire: Option<&FireShading>,
    ) {
        let sprite_mgr = gpu.sprite_mgr;
        crate::m3_in_m2_adapter::encode_m3_world(
            m3_gpu,
            gpu.device,
            encoder,
            targets,
            gpu.terrain_renderer,
            gpu.billboard_renderer,
            SpriteAtlases {
                atlas: texture_atlas(&*sprite_mgr.atlas),
                team: sprite_mgr.team_cache_atlas.as_deref().map(texture_atlas),
            },
            &self.frame.billboard_buf,
            &self.frame.billboards,
            &self.frame.sprite_order,
            fire,
            gpu.gtao,
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ObjectRule {
    pub(crate) own: bool,
    pub(crate) reflected: bool,
    pub(crate) surface_only: bool,
    pub(crate) half: bool,
    pub(crate) in_water: bool,
}

impl ObjectRule {
    pub(crate) const PLAIN: Self = Self {
        own: true,
        reflected: false,
        surface_only: false,
        half: false,
        in_water: false,
    };

    pub(crate) fn of(
        rules: &ClientRules,
        flags: u32,
        seen: Option<bool>,
        cell_flags: Option<u8>,
        media_pixel: impl FnOnce() -> bool,
    ) -> Option<Self> {
        let whole = seen?;
        let water_only = flags & rules.water_only_flag != 0;
        Some(Self {
            own: !water_only,
            reflected: Self::reflects(rules, cell_flags),
            surface_only: water_only,
            half: !whole,
            in_water: in_water(rules, cell_flags, media_pixel),
        })
    }

    pub(crate) fn under_model(self, model: Option<i32>, z: i32) -> Self {
        Self {
            reflected: self.reflected && model.is_none_or(|h| z < h),
            ..self
        }
    }

    pub(crate) fn reflects(rules: &ClientRules, cell_flags: Option<u8>) -> bool {
        cell_flags.is_some_and(|f| f & rules.reflect_cells != 0)
    }

    pub(crate) fn billboards(
        self,
        rules: &ClientRules,
        b: BillboardInstance,
        reflection: Option<BillboardInstance>,
        out: &mut Vec<BillboardInstance>,
    ) {
        let placed = |mut b: BillboardInstance| {
            if rules.bucket_depth {
                b.flags |= mandrake_view::billboard::BILLBOARD_FLAG_BUCKET_DEPTH;
            }
            if self.half {
                b.tint[3] *= 0.5;
            }
            b
        };
        let b = placed(b);
        if self.reflected {
            if self.surface_only {
                let mut r = b;
                r.flags |= mandrake_view::billboard::BILLBOARD_FLAG_MEDIA_EFFECT;
                out.push(r);
            } else {
                out.extend(reflection.map(placed));
            }
        }
        if self.own {
            out.push(if self.in_water {
                b.with_media_clip(0.0)
            } else {
                b
            });
        }
    }
}

pub(crate) fn in_water(
    rules: &ClientRules,
    cell_flags: Option<u8>,
    media_pixel: impl FnOnce() -> bool,
) -> bool {
    cell_flags.is_some_and(|f| f & rules.water_cells != 0) && media_pixel()
}

/// The client's sprite atlases are always uploaded `TextureAtlas`es (the sprite set holds them as
/// `dyn SpriteAtlas` so that its code needs no GPU).
fn texture_atlas(
    atlas: &dyn mandrake_view::billboard::SpriteAtlas,
) -> &mandrake_render::TextureAtlas {
    let any: &dyn std::any::Any = atlas;
    any.downcast_ref()
        .expect("the client's sprite atlases are TextureAtlases")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lists_keep_the_scene_s_order() {
        let one = |x: f32| {
            let mut b = BillboardInstance::default();
            b.tint[1] = x;
            vec![b]
        };
        let lists = || WorldLists {
            objects: one(1.0),
            local_projectiles: one(2.0),
            lightning: one(3.0),
            mesh_effects: one(4.0),
            particles: one(5.0),
            overlays: Vec::new(),
            sun_shadow_casters: Vec::new(),
        };
        let camera = Camera::default();
        let sizes = |rules| {
            let (b, _, visible_len) = assemble_world(rules, &camera, lists());
            assert_eq!(visible_len as usize, b.len());
            b.iter().map(|b| b.tint[1]).collect::<Vec<_>>()
        };
        assert_eq!(sizes(&ClientRules::MYTH2), [1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(sizes(&ClientRules::TFL), [1.0, 3.0, 2.0, 4.0, 5.0]);
    }

    #[test]
    fn combined_scenery_lights_merges_static_and_dynamic_lighten_without_duplication() {
        use crate::unit_anim::ShadowSprite;
        use mandrake_render::PointLight;
        use mandrake_view::model_surfaces::WorldFrame;
        use std::sync::Arc;

        let sim = Simulation::new(0);
        let frame = WorldFrame::new(64, 64);
        let lighten = ShadowSprite {
            flags: 1,
            offset_x: 24 << 16,
            offset_y: 24 << 16,
            width: 48,
            height: 48,
            pixels: Arc::from([255u8; 4]),
        };
        let darken = ShadowSprite {
            flags: 0,
            offset_x: 16 << 16,
            offset_y: 16 << 16,
            width: 32,
            height: 32,
            pixels: Arc::from([255u8; 4]),
        };
        let static_shadow = ObjectShadow::at((4_096, 8_192), 0x8000, &lighten);
        let dynamic_campfire = ObjectShadow::at((16_384, 12_288), 0x8000, &lighten);
        let dynamic_darken = ObjectShadow::at((20_480, 12_288), 0x8000, &darken);

        let mut static_lights = Vec::new();
        crate::lighting::extract_torch_lights_into(
            std::slice::from_ref(&static_shadow),
            &sim,
            frame,
            &mut static_lights,
        );
        let live_combined = combined_scenery_lights(
            &static_lights,
            &[dynamic_campfire.clone(), dynamic_darken.clone()],
            &sim,
            frame,
        );
        let single_frame_combined = combined_scenery_lights(
            &[],
            &[static_shadow, dynamic_campfire, dynamic_darken],
            &sim,
            frame,
        );

        assert_eq!(live_combined.len(), 2);
        assert_eq!(live_combined, single_frame_combined);
        let expected_dynamic = frame.from_engine([16_384.0, 12_288.0, 512.0]);
        assert_eq!(
            live_combined[1],
            PointLight {
                pos: [
                    expected_dynamic[0],
                    expected_dynamic[1],
                    expected_dynamic[2],
                    10.5
                ],
                color: [1.0, 0.65, 0.2, 1.35],
            }
        );
    }

    fn test_mesh_tag(cell_width: u16, cell_height: u16) -> MeshTag {
        let tag = mandrake_common::FourCC::new(*b"test");
        MeshTag {
            mesh_id: tag,
            landscape_tag: tag,
            media_tag: mandrake_common::FourCC::new(*b"    "),
            submesh_w: 1,
            submesh_h: 1,
            cell_width,
            cell_height,
            total_cells: u32::from(cell_width) * u32::from(cell_height),
            mesh_offset: 0,
            mesh_size: 0,
            cells: Vec::new(),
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
            landscape_shading: Default::default(),
            reverb: None,
        }
    }

    #[test]
    fn static_scenery_index_matches_retain_region_objects_and_preserves_order() {
        let mesh = test_mesh_tag(64, 64);
        let frame = mandrake_view::model_surfaces::WorldFrame::new(64, 64);
        let make = |col: i32, row: i32, flags: u32, id: f32| {
            let mut b = BillboardInstance {
                position: frame.from_engine([
                    (col << 9) as f32 + 128.0,
                    (row << 9) as f32 + 128.0,
                    0.0,
                ]),
                flags,
                ..Default::default()
            };
            b.tint[0] = id;
            b
        };
        let all = vec![
            make(5, 10, 0, 1.0),
            make(30, 12, 0, 2.0),
            make(
                60,
                60,
                mandrake_view::billboard::BILLBOARD_FLAG_CONNECTOR,
                3.0,
            ),
            make(12, 12, 0, 4.0),
            make(-2, 11, 0, 5.0),
            make(11, 11, 0, 6.0),
            make(
                2,
                2,
                mandrake_view::billboard::BILLBOARD_FLAG_SCREEN_OVERLAY,
                7.0,
            ),
            make(15, 10, 0, 8.0),
        ];
        let index = StaticSceneryIndex::build(&all, 64, 64);
        let region_a = ViewRegion {
            first_row: 10,
            last_row: 13,
            rect_last_row: 13,
            spans: vec![(5, 15), (10, 14), (10, 20)],
            built: Vec::new(),
        };
        let region_b = ViewRegion {
            first_row: 12,
            last_row: 13,
            rect_last_row: 13,
            spans: vec![(25, 35)],
            built: Vec::new(),
        };

        let mut indices = Vec::new();
        for region in [&region_a, &region_b] {
            index.collect_visible_indices(region, &mut indices);
            let indexed: Vec<BillboardInstance> =
                indices.iter().map(|&i| all[i as usize]).collect();
            let mut expected = all.clone();
            crate::region_view::retain_region_objects(&mut expected, Some(region), &mesh);
            assert_eq!(indexed, expected);
        }
    }

    #[test]
    fn visible_static_cache_invalidates_on_scenery_ripples_and_region_changes() {
        let frame = mandrake_view::model_surfaces::WorldFrame::new(32, 32);
        let mut b0 = BillboardInstance {
            position: frame.from_engine([(4 << 9) as f32 + 10.0, (4 << 9) as f32 + 10.0, 0.0]),
            ..Default::default()
        };
        b0.tint[0] = 1.0;
        let mut b1 = BillboardInstance {
            position: frame.from_engine([(20 << 9) as f32 + 10.0, (20 << 9) as f32 + 10.0, 0.0]),
            ..Default::default()
        };
        b1.tint[0] = 2.0;
        let mut all = vec![b0, b1];
        let mut index = StaticSceneryIndex::build(&all, 32, 32);
        let region = ViewRegion {
            first_row: 4,
            last_row: 5,
            rect_last_row: 5,
            spans: vec![(3, 6)],
            built: Vec::new(),
        };
        let mut caches = Myth2FrameCaches::default();

        let first = caches
            .visible_static_billboards(&all, &index, 0, 0, &region)
            .to_vec();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].tint[0], 1.0);

        all[0].media[2] = 0.75;
        let stale_if_same_gen = caches
            .visible_static_billboards(&all, &index, 0, 0, &region)
            .to_vec();
        assert_eq!(stale_if_same_gen[0].media[2], 0.0);

        let updated_ripple = caches
            .visible_static_billboards(&all, &index, 0, 1, &region)
            .to_vec();
        assert_eq!(updated_ripple[0].media[2], 0.75);

        all.remove(0);
        index = StaticSceneryIndex::build(&all, 32, 32);
        let after_destroy = caches
            .visible_static_billboards(&all, &index, 1, 1, &region)
            .to_vec();
        assert!(after_destroy.is_empty());

        caches.view_region_version = 1;
        let panned = ViewRegion {
            first_row: 20,
            last_row: 21,
            rect_last_row: 21,
            spans: vec![(18, 22)],
            built: Vec::new(),
        };
        let after_pan = caches
            .visible_static_billboards(&all, &index, 1, 1, &panned)
            .to_vec();
        assert_eq!(after_pan.len(), 1);
        assert_eq!(after_pan[0].tint[0], 2.0);
    }

    #[test]
    fn view_region_cache_key_distinguishes_camera_tick_and_media_changes() {
        let mesh = test_mesh_tag(64, 64);
        let cam = Camera::new([0.0, 0.0, 0.0], 12.0, 0.5, 0.7);
        let base = ViewRegionCacheKey::of(&cam, &mesh, 100, 0, (1280, 720), (32, 32), 10, 5);
        assert_eq!(
            base,
            ViewRegionCacheKey::of(&cam, &mesh, 100, 0, (1280, 720), (32, 32), 10, 5)
        );
        let turned = Camera::new([0.0, 0.0, 0.0], 12.0, 0.6, 0.7);
        assert_ne!(
            base,
            ViewRegionCacheKey::of(&turned, &mesh, 100, 0, (1280, 720), (32, 32), 10, 5)
        );
        assert_ne!(
            base,
            ViewRegionCacheKey::of(&cam, &mesh, 100, 0, (1280, 720), (32, 32), 12, 6)
        );
        assert_ne!(
            base,
            ViewRegionCacheKey::of(&cam, &mesh, 100, 1, (1280, 720), (32, 32), 10, 5)
        );
    }

    #[test]
    fn merge_daytime_bounce_lights_prioritizes_active_events_and_dedups_in_3d() {
        use mandrake_render::PointLight;

        let focus = [0.0, 0.0, 0.0];
        let make = |pos: [f32; 3], color: [f32; 3], intensity: f32| PointLight {
            pos: [pos[0], pos[1], pos[2], 12.0],
            color: [color[0], color[1], color[2], intensity],
        };

        let bolt_far = make([30.0, 1.0, 0.0], [0.52, 0.82, 1.0], 1.1);
        let bolt_near = make([5.0, 1.0, 0.0], [0.52, 0.82, 1.0], 1.1);
        let blast = make([10.0, 0.9, 10.0], [0.48, 0.82, 1.0], 1.6);
        let airborne_fireball = make([20.0, 4.8, 0.0], [1.0, 0.48, 0.12], 1.4);

        let overlapping_ground_fire = make([10.5, 0.7, 10.2], [1.0, 0.48, 0.10], 0.35);
        let ground_fire_under_airborne = make([20.0, 0.7, 0.0], [1.0, 0.48, 0.10], 0.35);
        let mut ambient = vec![overlapping_ground_fire, ground_fire_under_airborne];
        for i in 0..20 {
            ambient.push(make(
                [50.0 + i as f32 * 4.0, 1.0, 0.0],
                [1.0, 0.54, 0.14],
                0.34,
            ));
        }

        let merged = merge_daytime_bounce_lights(
            vec![bolt_far, bolt_near],
            vec![blast],
            vec![airborne_fireball],
            ambient,
            focus,
        );

        assert_eq!(merged.len(), crate::lighting::MAX_ACTIVE_LIGHTS);
        assert_eq!(merged[0], bolt_near);
        assert_eq!(merged[1], bolt_far);
        assert_eq!(merged[2], blast);
        assert_eq!(merged[3], airborne_fireball);
        assert!(
            !merged.contains(&overlapping_ground_fire),
            "ground fire coincident with active blast should be deduplicated"
        );
        assert!(
            merged.contains(&ground_fire_under_airborne),
            "ground fire below airborne projectile (dy > 3.0) must remain"
        );

        let empty =
            merge_daytime_bounce_lights(Vec::new(), Vec::new(), Vec::new(), Vec::new(), focus);
        assert!(empty.is_empty());

        let camera = Camera::default();
        let look_off = WorldLook {
            filtering: WorldFiltering::Myth2 {
                sampling: Sampling::Software,
                sprite_filter: None,
            },
            fog: None,
            lighting: Some(SceneLighting {
                ambient_tint: [1.0, 1.0, 1.0],
                ambient_blend: 0.0,
                lights: &[],
            }),
            fire_lights: &empty,
            point_shadows_enabled: false,
            sun: None,
        };
        let u_off = world_uniforms(&camera, (1024, 768), &look_off);
        assert_eq!(u_off.ambient_tint[3], 0.0);
        assert_eq!(u_off.light_params, [0, 0, 0, 0]);

        let look_day = WorldLook {
            fire_lights: &merged,
            ..look_off
        };
        let u_day = world_uniforms(&camera, (1024, 768), &look_day);
        assert_eq!(u_day.ambient_tint[3], 0.0);
        assert_eq!(
            u_day.light_params[0],
            crate::lighting::MAX_ACTIVE_LIGHTS as u32
        );
        assert_eq!(u_day.light_params[1], 1);
    }

    #[test]
    fn merge_daytime_bounce_lights_deduplicates_projectiles_overlapping_blasts() {
        use mandrake_render::PointLight;

        let make = |pos: [f32; 3], intensity: f32| PointLight {
            pos: [pos[0], pos[1], pos[2], 7.5],
            color: [1.0, 0.55, 0.15, intensity],
        };
        let blast = make([10.0, 1.0, 10.0], 0.72);
        let overlapping_bottle = make([13.0, 1.5, 12.0], 0.35);
        let distant_bottle = make([16.0, 1.0, 10.0], 0.35);
        let high_above_bottle = make([10.0, 6.0, 10.0], 0.35);

        let merged = merge_daytime_bounce_lights(
            Vec::new(),
            vec![blast],
            vec![overlapping_bottle, distant_bottle, high_above_bottle],
            Vec::new(),
            [10.0, 0.0, 10.0],
        );

        assert!(merged.contains(&blast));
        assert!(!merged.contains(&overlapping_bottle));
        assert!(merged.contains(&distant_bottle));
        assert!(merged.contains(&high_above_bottle));
    }

    #[test]
    fn merge_daytime_bounce_lights_does_not_dedup_opposite_polarity() {
        use mandrake_render::PointLight;

        let make = |pos: [f32; 3], intensity: f32| PointLight {
            pos: [pos[0], pos[1], pos[2], 10.0],
            color: [1.0, 1.0, 1.0, intensity],
        };
        let neg_blast = make([10.0, 1.0, 10.0], -1.6);
        let pos_proj_same_spot = make([10.5, 1.0, 10.5], 0.8);
        let neg_proj_same_spot = make([10.5, 1.0, 10.5], -0.6);
        let pos_ambient_same_spot = make([10.2, 1.0, 10.2], 0.4);

        let merged_proj = merge_daytime_bounce_lights(
            Vec::new(),
            vec![neg_blast],
            vec![pos_proj_same_spot, neg_proj_same_spot],
            Vec::new(),
            [10.0, 0.0, 10.0],
        );

        assert!(merged_proj.contains(&neg_blast));
        assert!(
            merged_proj.contains(&pos_proj_same_spot),
            "positive projectile overlapping negative blast must remain"
        );
        assert!(
            !merged_proj.contains(&neg_proj_same_spot),
            "same-polarity negative projectile overlapping negative blast should deduplicate"
        );

        let merged_ambient = merge_daytime_bounce_lights(
            Vec::new(),
            vec![neg_blast],
            Vec::new(),
            vec![pos_ambient_same_spot],
            [10.0, 0.0, 10.0],
        );
        assert!(merged_ambient.contains(&neg_blast));
        assert!(
            merged_ambient.contains(&pos_ambient_same_spot),
            "positive ambient firelight overlapping negative blast must remain"
        );
    }

    #[test]
    fn static_scenery_rect_and_offscreen_sun_caster_tail_stay_out_of_main_pass() {
        let frame = mandrake_view::model_surfaces::WorldFrame::new(64, 64);
        let make = |col: i32, row: i32, flags: u32, alpha: f32, id: f32| {
            let mut b = BillboardInstance {
                position: frame.from_engine([
                    (col << 9) as f32 + 128.0,
                    (row << 9) as f32 + 128.0,
                    0.0,
                ]),
                flags,
                ..Default::default()
            };
            b.tint = [id, 1.0, 1.0, alpha];
            b
        };

        let visible_tree = make(20, 20, 0, 1.0, 1.0);
        let offscreen_sun_tree = make(14, 20, 0, 1.0, 2.0);
        let offscreen_faded = make(15, 20, 0, 0.4, 3.0);
        let offscreen_reflection = make(
            15,
            21,
            mandrake_view::billboard::BILLBOARD_FLAG_REFLECTION,
            1.0,
            4.0,
        );
        let far_non_sun_tree = make(50, 50, 0, 1.0, 5.0);

        let all = vec![
            visible_tree,
            offscreen_sun_tree,
            offscreen_faded,
            offscreen_reflection,
            far_non_sun_tree,
        ];
        let index = StaticSceneryIndex::build(&all, 64, 64);

        let region = ViewRegion {
            first_row: 19,
            last_row: 22,
            rect_last_row: 22,
            spans: vec![(19, 23), (19, 23), (19, 23)],
            built: Vec::new(),
        };

        let mut rect_indices = Vec::new();
        index.collect_rect_indices(12, 24, 18, 23, &mut rect_indices);
        assert_eq!(rect_indices, vec![0, 1, 2, 3]);

        let cmin = [
            visible_tree.position[0].min(offscreen_sun_tree.position[0]) - 2.0,
            visible_tree.position[2].min(offscreen_sun_tree.position[2]) - 2.0,
        ];
        let cmax = [
            visible_tree.position[0].max(offscreen_sun_tree.position[0]) + 2.0,
            visible_tree.position[2].max(offscreen_sun_tree.position[2]) + 2.0,
        ];

        let mut caches = Myth2FrameCaches::default();
        let vis = caches
            .visible_static_billboards(&all, &index, 0, 0, &region)
            .to_vec();
        assert_eq!(vis.len(), 1);
        assert_eq!(vis[0].tint[0], 1.0);

        let off = caches
            .offscreen_sun_static_billboards(&all, &index, 0, 0, &region, frame, (cmin, cmax))
            .to_vec();
        assert_eq!(off.len(), 1);
        assert_eq!(off[0].tint[0], 2.0);

        let camera = Camera::default();
        let (billboards_on, order_on, visible_len_on) = assemble_world(
            &ClientRules::MYTH2,
            &camera,
            WorldLists {
                objects: vis.clone(),
                sun_shadow_casters: off,
                ..Default::default()
            },
        );
        assert_eq!(visible_len_on, 1);
        assert_eq!(billboards_on.len(), 2);
        assert_eq!(billboards_on[0].tint[0], 1.0);
        assert_eq!(billboards_on[1].tint[0], 2.0);
        assert!(order_on.reflections.end <= visible_len_on);
        assert!(order_on.sorted.end <= visible_len_on);
        assert!(order_on.interface.len() as u32 <= visible_len_on);
        assert!(order_on.overlay.end <= visible_len_on);

        let (billboards_off, _, visible_len_off) = assemble_world(
            &ClientRules::MYTH2,
            &camera,
            WorldLists {
                objects: vis,
                sun_shadow_casters: Vec::new(),
                ..Default::default()
            },
        );
        assert_eq!(visible_len_off, 1);
        assert_eq!(billboards_off.len(), 1);
    }

    #[test]
    fn merge_night_enhanced_lights_keeps_blasts_and_torches_above_starvation() {
        use mandrake_render::PointLight;

        let focus = [0.0, 0.0, 0.0];
        let make = |x: f32, z: f32, intensity: f32| PointLight {
            pos: [x, 1.0, z, 12.0],
            color: [1.0, 0.55, 0.15, intensity],
        };

        let bolt = make(40.0, 0.0, 2.0);
        let blast = make(35.0, 0.0, 4.5);
        let overlapping_proj = make(36.0, 0.0, 1.5);
        let mut projectiles = vec![overlapping_proj];
        for i in 0..16 {
            projectiles.push(make(2.0 + i as f32 * 1.5, 10.0, 1.4));
        }
        let torch = make(25.0, 25.0, 1.8);
        let local = make(30.0, 30.0, 1.1);

        let merged_full = merge_night_enhanced_lights(
            vec![bolt],
            vec![blast],
            projectiles,
            vec![torch],
            vec![local],
            focus,
        );
        assert_eq!(merged_full.len(), crate::lighting::MAX_ACTIVE_LIGHTS);
        assert_eq!(merged_full[0], bolt);
        assert_eq!(merged_full[1], blast);
        assert!(
            !merged_full.contains(&overlapping_proj),
            "projectile overlapping blast should dedup against blast"
        );

        let few_proj = vec![make(2.0, 10.0, 1.4), make(4.0, 10.0, 1.4)];
        let merged_with_torches = merge_night_enhanced_lights(
            vec![bolt],
            vec![blast],
            few_proj,
            vec![torch],
            vec![local],
            focus,
        );
        assert!(merged_with_torches.contains(&blast));
        assert!(merged_with_torches.contains(&torch));
        assert!(merged_with_torches.contains(&local));
        let torch_pos = merged_with_torches
            .iter()
            .position(|l| *l == torch)
            .unwrap();
        let local_pos = merged_with_torches
            .iter()
            .position(|l| *l == local)
            .unwrap();
        assert!(torch_pos < local_pos);
    }

    #[test]
    fn quantized_caster_xz_cache_stays_stable_across_small_pans() {
        let frame = mandrake_view::model_surfaces::WorldFrame::new(64, 64);
        let mut b = BillboardInstance {
            position: frame.from_engine([(14 << 9) as f32 + 128.0, (20 << 9) as f32 + 128.0, 0.0]),
            flags: 0,
            ..Default::default()
        };
        b.tint = [2.0, 1.0, 1.0, 1.0];
        let all = vec![b];
        let index = StaticSceneryIndex::build(&all, 64, 64);
        let region = ViewRegion {
            first_row: 30,
            last_row: 33,
            rect_last_row: 33,
            spans: vec![(30, 33), (30, 33), (30, 33)],
            built: Vec::new(),
        };

        let box_a = (
            [b.position[0] - 0.8, b.position[2] - 0.8],
            [b.position[0] + 0.8, b.position[2] + 0.8],
        );
        let (key_a, (exp_min, exp_max)) = quantize_caster_xz(box_a);
        assert!(exp_min[0] <= box_a.0[0] && exp_min[1] <= box_a.0[1]);
        assert!(exp_max[0] >= box_a.1[0] && exp_max[1] >= box_a.1[1]);

        let box_b = (
            [box_a.0[0] + 0.15, box_a.0[1] + 0.15],
            [box_a.1[0] + 0.15, box_a.1[1] + 0.15],
        );
        let (key_b, _) = quantize_caster_xz(box_b);
        assert_eq!(key_a, key_b);

        let mut caches = Myth2FrameCaches::default();
        let first = caches
            .offscreen_sun_static_billboards(&all, &index, 0, 0, &region, frame, box_a)
            .to_vec();
        assert_eq!(first.len(), 1);
        assert_eq!(caches.offscreen_sun_rect_rebuilds, 1);

        caches.view_region_version += 1;
        let second = caches
            .offscreen_sun_static_billboards(&all, &index, 0, 0, &region, frame, box_b)
            .to_vec();
        assert_eq!(second.len(), 1);
        assert_eq!(
            caches.offscreen_sun_rect_rebuilds, 1,
            "small pan inside quantized 2-cell step must reuse rect caster cache"
        );
    }
}
