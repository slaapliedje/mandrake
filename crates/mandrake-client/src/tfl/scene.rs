use crate::app::view_settings::ViewSettings;
use crate::args::Args;
use crate::corpse::StainSequence;
use crate::object_history::FRACTION_ONE;
use crate::object_sprites::{DrawnObject, ObjectDraw, ObjectFrame, SurfaceReflection, object_draw};
use crate::overlays::{
    TflFrameStyle, TflMonsterOverlay, band_rectangle_overlays, facing_arrows_at,
    tfl_selection_overlays,
};
use crate::render_passes::{
    PassSkips, SceneLighting, SpriteAtlases, WorldFiltering, WorldLook, WorldPasses, WorldTargets,
};
use crate::scenery_billboards::ObjectShadow;
use crate::tfl_game::{FrameTime, TflReplay};
use crate::tfl_hud::TflHudView;
use crate::tfl_map::TflMap;
use crate::tfl_models::TflModels;
use crate::tfl_objects::{
    TFL_CELL_SIZE, TflObjectSprites, TflSprites, WORLD_PER_RENDER_UNIT, tfl_sprites,
};
use crate::world_assembly::{ObjectRule, WorldFeed, WorldFrame, WorldGpu, WorldLists, WorldModels};
use crate::world_view::ClientRules;
use clap::Parser;
use mandrake_common::LocalRandom;
use mandrake_render::{
    BillboardRenderer, ModelRenderer, RenderPipelineConfig, TerrainMesh, TerrainRenderer,
    TranslucentBatch, create_atlas_from_images_with_offsets, grow_atlas_from_images_with_offsets,
};
use mandrake_tag::InterfaceColorTable;
use mandrake_tag::collection::CollectionTag;
use mandrake_view::landscape::{LandscapeTexels, ShadeOverlay};
use mandrake_view::projectile::EngineViewRows;
use mandrake_view::selection::{ObjectBounds, PixelRect};
use mandrake_view::{billboard::BillboardInstance, camera::Camera};
use tracing::info;

pub(super) const LOCAL_TEAM: i16 = 0;

use crate::tfl_lightning::TflBolts;
use crate::tfl_local_projectiles::TflLocal;

pub(super) const FIRST_VIEW_SIZE: (u32, u32) = (1024, 768);

pub(crate) fn start_camera(map: &TflMap, args: &Args) -> Camera {
    let teams = crate::start_camera::StartTeams {
        mode: 2,
        local_team: LOCAL_TEAM,
        players: Vec::new(),
    };
    crate::start_camera::initial_camera_with(&map.mesh, args, &teams, TFL_CELL_SIZE)
}

pub(crate) fn network_start_camera(map: &TflMap, args: &Args, local_team: i16) -> Camera {
    let teams = crate::start_camera::StartTeams {
        mode: 2,
        local_team,
        players: Vec::new(),
    };
    let mut args = args.clone();
    let legacy = args.target_x.is_some()
        || args.target_z.is_some()
        || args.zoom.is_some()
        || args.yaw.is_some()
        || args.pitch.is_some();
    if args.observer.is_none() && !legacy && tfl_start_marker(&map.mesh, local_team).is_none() {
        args.observer = Some(vec![
            f32::from(map.mesh.cell_width) * TFL_CELL_SIZE * 0.5,
            f32::from(map.mesh.cell_height) * TFL_CELL_SIZE * 0.5,
            0.0,
            mandrake_view::camera::myth_observer::START_ZOOM,
        ]);
    }
    crate::start_camera::initial_camera_with(&map.mesh, &args, &teams, TFL_CELL_SIZE)
}

pub(crate) fn tfl_start_marker(
    mesh: &mandrake_tag::MeshTag,
    local_team: i16,
) -> Option<&mandrake_tag::MarkerEntry> {
    mesh.observer_markers().find(|m| {
        mesh.palette_for_marker(m)
            .is_some_and(|p| p.team_index() == local_team)
    })
}

pub(crate) fn tfl_landscape_texels(
    tex: &mandrake_tag::collection::TerrainTexture,
) -> LandscapeTexels {
    let table = mandrake_tag::tfl::landscape_shading_table(
        &tex.palette16,
        tex.color_count,
        mandrake_tag::tfl::TFL_SHADING_LEVELS,
    );
    LandscapeTexels::with_table(tex, &table)
}

fn resolve_tfl_enhancement_packs(
    archive: &std::path::Path,
    plugin_args: &[String],
    enhancement_pack_args: &[String],
) -> Vec<(String, std::path::PathBuf)> {
    let mut explicit_names = enhancement_pack_args.to_vec();
    for plugin in plugin_args {
        let trimmed = plugin.trim();
        if !explicit_names
            .iter()
            .any(|existing| existing.trim().eq_ignore_ascii_case(trimmed))
        {
            explicit_names.push(plugin.clone());
        }
    }
    let explicit_packs = crate::map_load::enhancement_packs(archive, &explicit_names, false);
    for wanted in enhancement_pack_args {
        let trimmed = wanted.trim();
        if !explicit_packs
            .iter()
            .any(|(found, _)| found.trim().eq_ignore_ascii_case(trimmed))
        {
            tracing::warn!("Enhancement pack {wanted:?} was not found in plugins/");
        }
    }
    if !enhancement_pack_args.is_empty() || !explicit_packs.is_empty() {
        explicit_packs
    } else {
        crate::map_load::enhancement_packs(archive, &[], true)
    }
}

pub(super) fn tfl_landscape_detail(
    args: &Args,
    map: &TflMap,
) -> Option<std::sync::Arc<mandrake_render::detail::LandscapeDetail>> {
    let vfs = mandrake_common::game_vfs();
    let packs: Vec<mandrake_tag::TagArchive> =
        resolve_tfl_enhancement_packs(&args.archive, &args.plugin, &args.enhancement_packs)
            .iter()
            .filter_map(|(_, p)| mandrake_tag::TagArchive::open(vfs, &p.to_string_lossy()).ok())
            .collect();
    let search: Vec<&mandrake_tag::TagArchive> =
        packs.iter().chain(std::iter::once(&map.archive)).collect();
    crate::map_load::load_landscape_detail(&search, &map.mesh)
}

pub(crate) struct TflLook {
    pub(super) view: ViewSettings,
    pub(super) fog: Option<crate::fog::MapFog>,
    pub(super) lighting: Option<crate::lighting::MapLighting>,
    pub(super) fog_reload: Option<crate::fog::FogReload>,
    pub(super) lighting_reload: Option<crate::lighting::LightingReload>,
    pub(super) detail: Option<std::sync::Arc<mandrake_render::detail::LandscapeDetail>>,
    pub(super) water: Option<mandrake_view::water::WaterSettings>,
    pub(super) fog_seconds_override: Option<f32>,
}

fn tfl_fire_enhanced_warning(fire: crate::args::Fire) -> Option<&'static str> {
    (fire == crate::args::Fire::Enhanced)
        .then_some("--fire enhanced is not supported in TFL and is ignored")
}

impl TflLook {
    pub(crate) fn new(args: &Args, map: &TflMap, view: &ViewSettings, headless: bool) -> Self {
        if let Some(warning) = tfl_fire_enhanced_warning(view.fire) {
            tracing::warn!("{warning}");
            eprintln!("tfl: {warning}");
        }
        let extras = view.extras;
        let fog = extras
            .fog
            .then(|| {
                if headless {
                    crate::fog::MapFog::at_map_load_headless(args, &map.mesh)
                } else {
                    crate::fog::MapFog::at_map_load(args, &map.mesh)
                }
            })
            .filter(crate::fog::MapFog::has_height_fog);
        let lighting = extras.lighting.then(|| {
            let config = if headless && args.conf.is_none() {
                crate::lighting::LightingConfig::defaults()
            } else {
                let (config, _, diagnostics) = crate::lighting::load_native(args.conf.as_deref());
                for d in &diagnostics {
                    eprintln!("lighting: {d}");
                }
                config
            };
            crate::lighting::resolve_lighting_in(
                mandrake_tag::tfl::Game::Tfl,
                crate::args::Lighting::On,
                &config,
                &crate::lighting::flag_layer(args),
                map.mesh.mesh_id.as_str(),
            )
        });
        info!(
            "TFL look: detail shadows {}, fog {}, lighting {:?}, reflections' soft edge {}",
            extras.detail_shadows,
            fog.is_some(),
            lighting.filter(|l| l.enabled),
            view.reflection_soft_edge,
        );
        let lighting_reload = lighting.filter(|_| !headless).and_then(|_| {
            crate::lighting::LightingReload::for_tfl(args, map.mesh.mesh_id.as_str())
        });
        let fog_reload = fog
            .as_ref()
            .filter(|_| !headless)
            .and_then(|f| crate::fog::FogReload::at_map_load(args, &map.mesh, f));
        let detail = view
            .detail_textures
            .then(|| tfl_landscape_detail(args, map))
            .flatten();
        let mesh_id = map.mesh.mesh_id.as_str();
        let water = view
            .water_on(mesh_id)
            .then(|| crate::water_config::load(args.conf.as_deref(), headless, mesh_id));
        Self {
            view: view.clone(),
            fog,
            lighting,
            fog_reload,
            lighting_reload,
            detail,
            water,
            fog_seconds_override: None,
        }
    }

    pub(super) fn poll_reloads(&mut self) {
        if let (Some(reload), Some(fog)) = (self.fog_reload.as_mut(), self.fog.as_mut()) {
            reload.poll(fog);
        }
        if let (Some(reload), Some(lighting)) =
            (self.lighting_reload.as_mut(), self.lighting.as_mut())
        {
            reload.poll(lighting);
        }
    }

    pub(super) fn lit(&self) -> Option<&crate::lighting::MapLighting> {
        self.lighting.as_ref().filter(|l| l.enabled)
    }

    pub(crate) fn tfl_1_5() -> Self {
        let mut view = ViewSettings::of(&Args::parse_from(["mandrake"]));
        view.reflection_soft_edge = false;
        view.extras = crate::args::TflExtras {
            detail_shadows: false,
            fog: false,
            lighting: false,
        };
        Self {
            view,
            fog: None,
            lighting: None,
            fog_reload: None,
            lighting_reload: None,
            detail: None,
            water: None,
            fog_seconds_override: None,
        }
    }

    #[cfg(all(test, feature = "slow-tests"))]
    pub(crate) fn view(&self) -> &ViewSettings {
        &self.view
    }

    pub(crate) fn detail_shadows(&self) -> bool {
        self.view.extras.detail_shadows
    }

    pub(super) fn world_look<'a>(
        &'a self,
        lights: &'a [mandrake_render::PointLight],
    ) -> WorldLook<'a> {
        WorldLook {
            filtering: WorldFiltering::tfl(self.view.sampling, self.view.sprite_filter),
            fog: self.fog.as_ref().map(|f| {
                (
                    f,
                    self.fog_seconds_override.unwrap_or_else(|| f.seconds_now()),
                )
            }),
            lighting: self.lit().map(|l| SceneLighting {
                ambient_tint: l.ambient_tint,
                enabled: true,
                lights,
            }),
            fire_lights: &[],
        }
    }
}

pub(super) fn glide_allowed() -> bool {
    static ALLOWED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ALLOWED.get_or_init(|| std::env::var("M2_TFL_GLIDE").map_or(true, |v| v != "0"))
}

pub(super) fn glide(drawn: &mut DrawnObject, replay: &TflReplay, fraction: i32) {
    let tick = replay.tick();
    let Some([x, y, z]) = replay
        .stride(drawn.object as usize)
        .and_then(|s| s.at_tick(tick, fraction))
    else {
        return;
    };
    let fraction = fraction.clamp(0, FRACTION_ONE);
    drawn.world = [x, y, i32::from(glide_height(z, drawn, tick, fraction))];
    drawn.position = crate::tfl_objects::world_render_position(drawn.world, replay.cells_across());
}

pub(super) fn glide_height(z: i32, drawn: &DrawnObject, tick: u32, fraction: i32) -> i16 {
    let index = drawn.object as usize;
    let float_height_at = |t: u32| crate::world_view::tfl::drawn_height(0, drawn.flags, index, t);
    let (before, live) = (
        float_height_at(tick.saturating_sub(1)),
        float_height_at(tick),
    );
    let float_height = before + (((live - before) * fraction) >> 16);
    (z as i16).wrapping_add(float_height as i16)
}

pub(crate) struct TflScene {
    pub(super) terrain_renderer: TerrainRenderer,
    pub(super) model_renderer: ModelRenderer,
    pub(super) billboard_renderer: BillboardRenderer,
    pub(super) terrain_mesh: TerrainMesh,
    pub(super) waves: Option<crate::tfl_landscape::TflWaves>,
    pub(super) ground: Option<TflGround>,
    pub(super) models: TflModels,
    pub(super) sprites: TflSprites,
    pub(super) atlas: mandrake_render::TextureAtlas,
    pub(super) atlas_images: usize,
    pub(super) drawn: Vec<(BillboardInstance, Option<BillboardInstance>, ObjectRule)>,
    pub(super) cell_flags: Vec<mandrake_tag::tfl::TflCell>,
    pub(super) ground_tick: Option<u32>,
    pub(super) ground_version: u64,
    pub(super) translucent_batch: TranslucentBatch,
    pub(super) first_pass_batch: TranslucentBatch,
    pub(super) prepared: Option<(u64, Camera, i32)>,
    pub(super) cells: (u32, u32),
    pub(super) model_reflections: mandrake_render::ReflectionBatch,
    pub(super) reflection_tint: [u8; 8],
    pub(super) ground_glow: bool,
    pub(super) glow: Vec<crate::scenery_billboards::ObjectShadow>,
    pub(super) lights: Vec<mandrake_render::PointLight>,
    pub(super) fires: Option<crate::lighting::tfl::TflFires>,
    pub(super) ripple: Option<crate::tfl_landscape::Waves>,
    pub(super) interface_colors: Option<InterfaceColorTable>,
    pub(super) markers: TflMarkers,
    pub(super) framed: Vec<Framed>,
    pub(super) weather: Option<TflWeather>,
    pub(super) weather_tried: bool,
    pub(super) look: TflLook,
    pub(super) reflection_edge: Option<((u32, u32), mandrake_render::ReflectionEdge)>,
    pub(super) detail_applied: bool,
    pub(super) water: Option<crate::tfl_water::TflWater>,
    pub(super) water_followed: bool,
    pub(super) water_time: FrameTime,
    pub(super) water_clock_override: Option<(f64, f32, bool)>,
    pub(super) local: Option<TflLocal>,
    pub(super) local_tried: bool,
    pub(super) fixed_frames: bool,
    pub(super) glide: bool,
    pub(super) bolts: TflBolts,
    pub(super) bolts_random: LocalRandom,
    pub(super) view_size: (u32, u32),
    pub(super) render_size: (u32, u32),
    pub(super) pending_static_shadows: Option<Vec<ObjectShadow>>,
    pub(super) pending_dynamic_shadows: Option<Vec<ObjectShadow>>,
    pub(super) applied_static_version: Option<(u64, u64)>,
    pub(super) applied_dynamic_version: Option<(u64, u64, u64)>,
    pub(super) glow_version: u64,
    pub(super) glow_scratch: Vec<crate::scenery_billboards::ObjectShadow>,
    pub(super) sight_cache: Option<(u32, bool, Option<crate::world_view::ViewSight>)>,
    pub(super) lit_projectiles: std::collections::HashSet<usize>,
    pub(super) lit_projectiles_version: Option<u64>,
    pub(super) view_region_cache: TflViewRegionCache,
    pub(super) live_cache: crate::world_view::tfl::TflLiveCache,
    pub(super) tick_cache: TflTickCache,
    pub(super) shadow_cache: TflShadowCache,
    pub(super) dynamic_objects_scratch: Vec<(DrawnObject, ObjectRule, bool)>,
    pub(super) dynamic_scenery_shadows_scratch: Vec<(i32, ObjectShadow)>,
    pub(super) dynamic_shadows_scratch: Vec<(i32, ObjectShadow)>,
    pub(super) dynamic_drawn_scratch: Vec<(
        i32,
        BillboardInstance,
        Option<BillboardInstance>,
        ObjectRule,
    )>,
    pub(super) rippling_drawn_scratch: Vec<(
        i32,
        BillboardInstance,
        Option<BillboardInstance>,
        ObjectRule,
    )>,
    pub(super) local_ground_scratch: Vec<(DrawnObject, ObjectRule)>,
    pub(super) fire_lights_scratch: Vec<mandrake_render::PointLight>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TflViewRegionKey {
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
    cells: (u32, u32),
    ground_version: u64,
}

impl TflViewRegionKey {
    pub(super) fn of(
        camera: &Camera,
        size: (u32, u32),
        bars: (i32, i32),
        cells: (u32, u32),
        ground_version: u64,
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
            cells,
            ground_version,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct TflViewFrustum {
    eye: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    forward: [f32; 3],
    top: f32,
    left: f32,
    bottom: f32,
    right_ext: f32,
    top_scale: f32,
    left_scale: f32,
    bottom_scale: f32,
    right_scale: f32,
}

impl TflViewFrustum {
    pub(super) fn from_region_view(view: &mandrake_view::view_region::RegionView) -> Self {
        let [top, left, bottom, right_ext] = view.extents;
        Self {
            eye: view.eye,
            right: view.axes[0],
            up: view.axes[1],
            forward: [-view.axes[2][0], -view.axes[2][1], -view.axes[2][2]],
            top,
            left,
            bottom,
            right_ext,
            top_scale: (1.0 + top * top).sqrt(),
            left_scale: (1.0 + left * left).sqrt(),
            bottom_scale: (1.0 + bottom * bottom).sqrt(),
            right_scale: (1.0 + right_ext * right_ext).sqrt(),
        }
    }

    pub(super) fn sphere_intersects(&self, world: [i32; 3], radius: f32) -> bool {
        let dx = world[0] as f32 - self.eye[0];
        let dy = world[1] as f32 - self.eye[1];
        let dz = world[2] as f32 - self.eye[2];
        let z = dx * self.forward[0] + dy * self.forward[1] + dz * self.forward[2];
        if z < -radius {
            return false;
        }
        let x = dx * self.right[0] + dy * self.right[1] + dz * self.right[2];
        if x - self.left * z < -radius * self.left_scale
            || self.right_ext * z - x < -radius * self.right_scale
        {
            return false;
        }
        let y = dx * self.up[0] + dy * self.up[1] + dz * self.up[2];
        y - self.bottom * z >= -radius * self.bottom_scale
            && self.top * z - y >= -radius * self.top_scale
    }
}

pub(super) struct TflViewRegionEntry {
    pub(super) key: TflViewRegionKey,
    pub(super) version: u64,
    pub(super) view: mandrake_view::view_region::RegionView,
    pub(super) region: mandrake_view::view_region::ViewRegion,
    pub(super) frustum: TflViewFrustum,
    pub(super) outline: Option<crate::minimap::OutlineView>,
}

#[derive(Default)]
pub(super) struct TflViewRegionCache {
    entries: [Option<TflViewRegionEntry>; 2],
    next_version: u64,
    #[cfg(test)]
    builds: usize,
}

impl TflViewRegionCache {
    pub(super) fn get_by_version(&self, version: u64) -> Option<&TflViewRegionEntry> {
        self.entries
            .iter()
            .flatten()
            .find(|entry| entry.version == version)
    }

    pub(super) fn get(
        &self,
        camera: &Camera,
        size: (u32, u32),
        bars: (i32, i32),
        cells: (u32, u32),
        ground_version: u64,
    ) -> Option<&TflViewRegionEntry> {
        let key = TflViewRegionKey::of(camera, size, bars, cells, ground_version);
        self.entries.iter().flatten().find(|entry| entry.key == key)
    }

    pub(super) fn resolve(
        &mut self,
        camera: &Camera,
        size: (u32, u32),
        bars: (i32, i32),
        cells: (u32, u32),
        ground_version: u64,
        cell_flags: &[mandrake_tag::tfl::TflCell],
    ) -> &TflViewRegionEntry {
        let key = TflViewRegionKey::of(camera, size, bars, cells, ground_version);
        if self.entries[0].as_ref().is_some_and(|e| e.key == key) {
            return self.entries[0].as_ref().unwrap();
        }
        if self.entries[1].as_ref().is_some_and(|e| e.key == key) {
            self.entries.swap(0, 1);
            return self.entries[0].as_ref().unwrap();
        }
        let (view, region) = tfl_region_parts(camera, size, bars, cells, cell_flags);
        let frustum = TflViewFrustum::from_region_view(&view);
        self.next_version = self.next_version.wrapping_add(1);
        #[cfg(test)]
        {
            self.builds += 1;
        }
        let entry = TflViewRegionEntry {
            key,
            version: self.next_version,
            view,
            region,
            frustum,
            outline: None,
        };
        let prev = self.entries[0].replace(entry);
        self.entries[1] = prev;
        self.entries[0].as_ref().unwrap()
    }

    pub(super) fn resolve_outline(
        &mut self,
        camera: &Camera,
        size: (u32, u32),
        bars: (i32, i32),
        cells: (u32, u32),
        ground_version: u64,
        cell_flags: &[mandrake_tag::tfl::TflCell],
    ) -> &crate::minimap::OutlineView {
        self.resolve(camera, size, bars, cells, ground_version, cell_flags);
        let entry = self.entries[0].as_mut().unwrap();
        entry.outline.get_or_insert_with(|| {
            crate::tfl_minimap::view_outline_from_parts(
                &entry.view,
                &entry.region,
                cells,
                cell_flags,
            )
        })
    }
}

const FALLBACK_CULL_RADIUS_WORLD: f32 = 4096.0;
const REFLECTION_RIPPLE_PAD_WORLD: f32 = 256.0;

pub(super) fn object_in_view(
    region: &mandrake_view::view_region::ViewRegion,
    frustum: &TflViewFrustum,
    o: &DrawnObject,
    reflected: bool,
    bounds: Option<crate::tfl_objects::SequenceCullBounds>,
    extra_pad: f32,
) -> bool {
    let col = o.world[0] >> 10;
    let row = o.world[1] >> 10;
    if crate::region_view::object_cell_in_region(region, col, row) {
        return true;
    }
    let radius = match bounds {
        Some(b) if b.velocity_aligned => return true,
        Some(b) => b.max_radius_world * (o.scale.max(0) as f32 / 256.0) + extra_pad,
        None => {
            if o.velocity != [0; 3] {
                return true;
            }
            FALLBACK_CULL_RADIUS_WORLD + extra_pad
        }
    };
    if frustum.sphere_intersects(o.world, radius) {
        return true;
    }
    if reflected {
        let mirrored = [o.world[0], o.world[1], -o.world[2]];
        if frustum.sphere_intersects(mirrored, radius + REFLECTION_RIPPLE_PAD_WORLD) {
            return true;
        }
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct TflShadowShapeKey {
    collection: mandrake_common::FourCC,
    sequence: u8,
    frame: i32,
    view: u8,
    facing: u16,
    scale: i32,
    flags: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct TflShadowKey {
    shape: TflShadowShapeKey,
    world: [i32; 3],
    above_ground: i16,
    in_water_top: Option<i32>,
    transfer: (u8, u8, u8),
}

#[derive(Default)]
pub(super) struct TflShadowCache {
    detail: Option<bool>,
    shape_map: std::collections::HashMap<TflShadowShapeKey, Option<crate::unit_anim::ShadowSprite>>,
    prev_static: Vec<(TflShadowKey, Option<ObjectShadow>)>,
    prev_dynamic: Vec<(TflShadowKey, Option<ObjectShadow>)>,
    static_version: u64,
    dynamic_version: u64,
    #[cfg(test)]
    shape_computes: usize,
}

impl TflShadowCache {
    pub(super) fn begin_detail(&mut self, detail: bool) {
        if self.detail != Some(detail) {
            self.shape_map.clear();
            self.prev_static.clear();
            self.prev_dynamic.clear();
            self.detail = Some(detail);
            self.static_version = self.static_version.wrapping_add(1);
            self.dynamic_version = self.dynamic_version.wrapping_add(1);
        }
        if self.shape_map.len() > 8192 {
            self.shape_map.clear();
        }
    }

    fn key_for(
        sim: &mandrake_tfl_sim::TflSim,
        o: &DrawnObject,
        rule: &ObjectRule,
    ) -> Option<TflShadowKey> {
        if !rule.own || o.hidden || o.sequence == 0xff || o.flags & OBJECT_NO_SHADOW != 0 {
            return None;
        }
        let object = sim.objects.get(usize::try_from(o.object).ok()?)?;
        Some(TflShadowKey {
            shape: TflShadowShapeKey {
                collection: o.collection,
                sequence: o.sequence,
                frame: o.frame,
                view: o.view,
                facing: o.facing,
                scale: o.scale,
                flags: o.flags,
            },
            world: o.world,
            above_ground: object.above_ground,
            in_water_top: rule.in_water.then(|| object.z + i32::from(object.top)),
            transfer: o.transfer,
        })
    }

    fn resolve_in(
        prev: &mut Vec<(TflShadowKey, Option<ObjectShadow>)>,
        shape_map: &mut std::collections::HashMap<
            TflShadowShapeKey,
            Option<crate::unit_anim::ShadowSprite>,
        >,
        #[cfg(test)] shape_computes: &mut usize,
        slot: usize,
        key: TflShadowKey,
        compute_shape: impl FnOnce() -> Option<crate::unit_anim::ShadowSprite>,
    ) -> (Option<ObjectShadow>, bool) {
        if let Some((prev_key, prev_val)) = prev.get(slot)
            && *prev_key == key
        {
            return (prev_val.clone(), false);
        }
        let (mode, count, period) = key.transfer;
        let place = mandrake_view::landscape::TflShadowPlace {
            above_ground: key.above_ground,
            drawn_height: key.world[2],
            in_water_top: key.in_water_top,
            transfer: (
                mode,
                mandrake_view::projectile::fade_ratio(count, period).unwrap_or(0) as u16,
            ),
        };
        let computed =
            mandrake_view::landscape::tfl_shadow_intensity(&place).and_then(|intensity| {
                let sprite = if let Some(cached) = shape_map.get(&key.shape) {
                    cached.as_ref()?
                } else {
                    #[cfg(test)]
                    {
                        *shape_computes += 1;
                    }
                    let built = compute_shape();
                    shape_map.entry(key.shape).or_insert(built).as_ref()?
                };
                Some(ObjectShadow::at(
                    (key.world[0], key.world[1]),
                    intensity,
                    sprite,
                ))
            });
        if slot < prev.len() {
            prev[slot] = (key, computed.clone());
        } else {
            debug_assert_eq!(slot, prev.len());
            prev.push((key, computed.clone()));
        }
        (computed, true)
    }

    pub(super) fn resolve_static(
        &mut self,
        slot: usize,
        key: TflShadowKey,
        compute_shape: impl FnOnce() -> Option<crate::unit_anim::ShadowSprite>,
    ) -> (Option<ObjectShadow>, bool) {
        Self::resolve_in(
            &mut self.prev_static,
            &mut self.shape_map,
            #[cfg(test)]
            &mut self.shape_computes,
            slot,
            key,
            compute_shape,
        )
    }

    pub(super) fn resolve_dynamic(
        &mut self,
        slot: usize,
        key: TflShadowKey,
        compute_shape: impl FnOnce() -> Option<crate::unit_anim::ShadowSprite>,
    ) -> (Option<ObjectShadow>, bool) {
        Self::resolve_in(
            &mut self.prev_dynamic,
            &mut self.shape_map,
            #[cfg(test)]
            &mut self.shape_computes,
            slot,
            key,
            compute_shape,
        )
    }

    pub(super) fn finish_static(&mut self, count: usize, any_changed: bool) {
        if self.prev_static.len() != count || any_changed {
            self.prev_static.truncate(count);
            self.static_version = self.static_version.wrapping_add(1);
        }
    }

    pub(super) fn finish_dynamic(&mut self, count: usize, any_changed: bool) {
        if self.prev_dynamic.len() != count || any_changed {
            self.prev_dynamic.truncate(count);
            self.dynamic_version = self.dynamic_version.wrapping_add(1);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TflTickCacheKey {
    live_version: u64,
    ground_version: u64,
    observer: bool,
    glides: bool,
    interp_enabled: bool,
    has_ground: bool,
    detail_shadows: bool,
}

pub(super) struct StaticTickObject {
    drawn: DrawnObject,
    rule: ObjectRule,
    still: bool,
}

pub(super) struct DynamicTickEntry {
    live_index: usize,
    moving_slot: Option<usize>,
    has_stride: bool,
}

#[derive(Default)]
pub(super) struct TflTickCache {
    key: Option<TflTickCacheKey>,
    version: u64,
    static_objects: Vec<StaticTickObject>,
    static_scenery_shadows: Vec<(i32, ObjectShadow)>,
    static_unit_shadows: Vec<(i32, ObjectShadow)>,
    dynamic_entries: Vec<DynamicTickEntry>,
    visible_static_key: Option<(u64, u64, usize)>,
    visible_static_drawn: Vec<(
        i32,
        BillboardInstance,
        Option<BillboardInstance>,
        ObjectRule,
    )>,
    rippling_static_indices: Vec<usize>,
}

pub(super) fn tfl_deferred_tiles(
    cells: &[mandrake_tag::tfl::TflCell],
    (cell_w, cell_h): (u32, u32),
    tex_w: u32,
    tex_h: u32,
) -> crate::myth2_rig::DeferredLandscapeTiles {
    crate::myth2_rig::DeferredLandscapeTiles::from_grid(
        cell_w,
        cell_h,
        TFL_CELL_SIZE,
        tex_w,
        tex_h,
        |c, r| {
            let cell = cells.get((r * cell_w + c) as usize)?;
            let ph = f32::from(cell.physical_height) / WORLD_PER_RENDER_UNIT;
            let dh = f32::from(crate::tfl_landscape::drawn_height(cell)) / WORLD_PER_RENDER_UNIT;
            Some((ph.min(dh), ph.max(dh)))
        },
    )
}

pub(super) struct TflGround {
    pub(super) stains: TflStains,
    pub(super) texture: mandrake_render::LandscapeTexture,
    pub(super) static_shadows: Vec<ObjectShadow>,
    pub(super) dynamic_shadows: Vec<ObjectShadow>,
    pub(super) static_grid: crate::myth2_rig::StaticShadowGridCache,
    pub(super) overlay_diff_scratch: mandrake_view::landscape::OverlayDiffScratch,
    pub(super) upload: crate::myth2_rig::LandscapeUpload,
    pub(super) deferred_tiles: crate::myth2_rig::DeferredLandscapeTiles,
    pub(super) pending_dirty: Vec<mandrake_view::landscape::PixelRect>,
    pub(super) dirty_scratch: Vec<mandrake_view::landscape::PixelRect>,
}

impl TflGround {
    pub(super) fn paint(
        &mut self,
        map: &TflMap,
        replay: &TflReplay,
        before_mark: &mut dyn FnMut(Option<u32>, &mut LocalRandom),
    ) {
        self.pending_dirty
            .extend(self.stains.paint(map, replay, before_mark));
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn upload_changes(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        camera: &Camera,
        scene_size: (u32, u32),
        pending_static: Option<Vec<ObjectShadow>>,
        pending_dynamic: Option<Vec<ObjectShadow>>,
    ) {
        if self.pending_dirty.is_empty()
            && pending_static.is_none()
            && pending_dynamic.is_none()
            && !self.deferred_tiles.has_deferred()
        {
            return;
        }
        let texels = &mut self.stains.texels;
        let (w, h) = (texels.width, texels.height);
        let mut dirty = std::mem::take(&mut self.dirty_scratch);
        dirty.clear();
        dirty.append(&mut self.pending_dirty);

        if let Some(new_static) = pending_static
            && !crate::myth2_rig::shadows_equal(&self.static_shadows, &new_static)
        {
            let old_s: Vec<ShadeOverlay<'_>> = self
                .static_shadows
                .iter()
                .map(ObjectShadow::overlay)
                .collect();
            let new_s: Vec<ShadeOverlay<'_>> =
                new_static.iter().map(ObjectShadow::overlay).collect();
            mandrake_view::landscape::changed_overlay_rects_into(
                &old_s,
                &new_s,
                w,
                h,
                &mut self.overlay_diff_scratch,
                &mut dirty,
            );
            drop((old_s, new_s));
            self.static_shadows = new_static;
            self.static_grid.valid = false;
        }

        if let Some(new_dynamic) = pending_dynamic
            && !crate::myth2_rig::shadows_equal(&self.dynamic_shadows, &new_dynamic)
        {
            let old_d: Vec<ShadeOverlay<'_>> = self
                .dynamic_shadows
                .iter()
                .map(ObjectShadow::overlay)
                .collect();
            let new_d: Vec<ShadeOverlay<'_>> =
                new_dynamic.iter().map(ObjectShadow::overlay).collect();
            mandrake_view::landscape::changed_overlay_rects_into(
                &old_d,
                &new_d,
                w,
                h,
                &mut self.overlay_diff_scratch,
                &mut dirty,
            );
            drop((old_d, new_d));
            self.dynamic_shadows = new_dynamic;
        }

        self.deferred_tiles
            .filter_dirty(&mut dirty, camera, scene_size);

        if !dirty.is_empty() {
            self.static_grid.ensure(&self.static_shadows, w, h, false);
            let dynamic_overlays: Vec<ShadeOverlay<'_>> = self
                .dynamic_shadows
                .iter()
                .map(ObjectShadow::overlay)
                .collect();
            self.upload.clear();
            let upload = &mut self.upload;
            let static_shadows = &self.static_shadows;
            texels.rebuild_regions_with_static(
                &mut dirty,
                &self.static_grid.grid,
                |i| static_shadows[i].overlay(),
                &dynamic_overlays,
                |rect, write_rgba| {
                    upload.add_with(rect, |dst, padded| write_rgba(dst, padded));
                },
            );
            upload.encode_into(device, queue, encoder, &mut self.texture);
        }

        dirty.clear();
        self.dirty_scratch = dirty;
    }
}

pub(super) fn shadow_shape_of(
    sprites: &TflSprites,
    o: &DrawnObject,
    detail: bool,
) -> Option<crate::unit_anim::ShadowSprite> {
    let seq = sprites.decoded(o)?;
    let frame = seq
        .frames
        .get(usize::try_from(o.frame).unwrap_or(0) % seq.frames.len().max(1))?;
    if detail {
        let scale = (i64::from(o.scale) * 7 / 10).clamp(0, 0xffff) as u16;
        crate::shadowgen::drawn_shadow(
            &seq.sequence,
            frame,
            &crate::shadowgen::ShadowObject {
                facing: o.facing,
                stored_view: o.view.into(),
                scale,
                flags: o.flags,
            },
        )
    } else {
        frame.shadow.clone()
    }
}

pub(super) const OBJECT_NO_SHADOW: u32 = 0x20_0000;

pub(super) type RemappedStain = (StainSequence, [u8; 256]);

pub(crate) struct TflStains {
    pub(super) texels: LandscapeTexels,
    pub(super) sequences:
        std::collections::BTreeMap<(mandrake_common::FourCC, i16), Option<RemappedStain>>,
    pub(super) random: LocalRandom,
    pub(super) painted: usize,
    pub(super) marks_painted: usize,
}

impl TflStains {
    pub(crate) fn new(map: &TflMap, mut texels: LandscapeTexels) -> Self {
        match map
            .tag(b".256", map.tfl_mesh.landscape_tag)
            .and_then(|d| tag_blend_table(&d))
        {
            Some(table) => texels.set_blend_table(table),
            None => texels.prepare_stains(),
        }
        Self {
            texels,
            sequences: std::collections::BTreeMap::new(),
            random: LocalRandom::new(0),
            painted: 0,
            marks_painted: 0,
        }
    }

    pub(crate) fn paint(
        &mut self,
        map: &TflMap,
        replay: &TflReplay,
        before_mark: &mut dyn FnMut(Option<u32>, &mut LocalRandom),
    ) -> Vec<mandrake_view::landscape::PixelRect> {
        let (stains, marks) = (
            replay.stains_from(self.painted),
            replay.marks_from(self.marks_painted),
        );
        let mut dirty = Vec::new();
        if stains.is_empty() && marks.is_empty() {
            before_mark(None, &mut self.random);
            return dirty;
        }
        let sim = replay.sim();
        let is_media = |x: i32, y: i32| sim.is_some_and(|s| s.media_pixel(x, y).unwrap_or(false));
        let (mut si, mut mi) = (0usize, 0usize);
        loop {
            let stain_next = match (stains.get(si), marks.get(mi)) {
                (Some(s), Some(m)) => s.order < m.order(),
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            if stain_next {
                before_mark(Some(stains[si].order), &mut self.random);
                dirty.extend(self.paint_stain(map, &stains[si], &is_media));
                si += 1;
            } else {
                before_mark(Some(marks[mi].order()), &mut self.random);
                dirty.extend(self.paint_mark(&marks[mi], &is_media));
                mi += 1;
            }
        }
        before_mark(None, &mut self.random);
        info!(
            "TFL marks: {} stains, {} blood and footprints painted at tick {}",
            si,
            mi,
            replay.tick()
        );
        self.painted += si;
        self.marks_painted += mi;
        dirty
    }

    pub(super) fn paint_stain(
        &mut self,
        map: &TflMap,
        s: &mandrake_tfl_sim::stains::Stain,
        is_media: &dyn Fn(i32, i32) -> bool,
    ) -> Option<mandrake_view::landscape::PixelRect> {
        let collection = s.collection?;
        let texels = &self.texels;
        let stain = self
            .sequences
            .entry((collection, s.sequence))
            .or_insert_with(|| {
                let stain = map
                    .tag(b".256", collection)
                    .and_then(|d| CollectionTag::from_bytes_tfl(&d).ok())
                    .and_then(|c| StainSequence::from_collection(&c, s.sequence as usize))?;
                let remap = texels.stain_remap(&stain.color_table);
                Some((stain, remap))
            });
        let (bitmap, remap) = stain
            .as_ref()
            .and_then(|(st, remap)| Some((st.bitmap(s.random)?, remap)))?;
        let mirror = crate::landscape_edit::stain_mirror(&mut self.random);
        self.texels
            .apply_stain_remapped(bitmap, remap, (s.world[0], s.world[1]), mirror, is_media)
    }

    pub(super) fn paint_mark(
        &mut self,
        mark: &mandrake_tfl_sim::stains::Mark,
        is_media: &dyn Fn(i32, i32) -> bool,
    ) -> Option<mandrake_view::landscape::PixelRect> {
        let random = &mut self.random;
        match mark {
            mandrake_tfl_sim::stains::Mark::Blood(b) => {
                self.texels
                    .bloody_mesh((b.world[0], b.world[1]), is_media, &mut || {
                        random.next_u16()
                    })
            }
            mandrake_tfl_sim::stains::Mark::Footprint(f) => {
                self.texels
                    .footstep_above(f.world, TFL_FOOTPRINT_SHADE, &mut || random.next_u16())
            }
        }
    }
}

pub(super) const TFL_FOOTPRINT_SHADE: u8 = 0x28;

pub(super) fn tag_blend_table(data: &[u8]) -> Option<Vec<u8>> {
    let word = |at: usize| {
        data.get(at..at + 4)
            .map(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (count, offset) = (word(0xa0)?, usize::try_from(word(0xa4)?).ok()?);
    let start = mandrake_tag::collection::TerrainTexture::HDR + offset;
    (count != 0)
        .then(|| data.get(start..start + (1 << 16)))
        .flatten()
        .map(<[u8]>::to_vec)
}

pub(super) fn shared_random<'a>(
    local: &'a mut Option<TflLocal>,
    ground: &'a mut Option<TflGround>,
    bolts: &'a mut LocalRandom,
) -> &'a mut LocalRandom {
    match (local.as_mut(), ground.as_mut()) {
        (Some(l), _) => l.local.random_mut(),
        (None, Some(g)) => &mut g.stains.random,
        (None, None) => bolts,
    }
}

pub(super) const WEATHER_WARM_UP_TICKS: u32 = 300;

pub(super) struct TflWeather {
    pub(super) field: crate::particles::ParticleField,
    pub(super) wind: Option<crate::particles::LocalWind>,
    pub(super) visual: crate::unit_anim::SequenceVisual,
    pub(super) flags: Vec<u32>,
    pub(super) scale: i16,
    pub(super) sprites: Option<crate::particles::ParticleSprites>,
    pub(super) tick: u32,
    pub(super) fraction: i32,
}

impl TflWeather {
    pub(super) fn new(
        map: &TflMap,
        replay: &TflReplay,
        sprites: &mut TflSprites,
        eye: (i32, i32),
        random: &mut LocalRandom,
    ) -> Option<Self> {
        let sim = replay.sim()?;
        sim.particles.as_ref()?;
        let tag = sim.particle_system_tag()?;
        let definition = crate::particles::ParticleDefinition::parse_tfl(&map.tag(b"part", tag)?)?;
        let index = usize::try_from(definition.sequence).ok()?;
        let (visual, flags) =
            sprites.particle_sequence(map, definition.collection_reference, index)?;
        let shape = crate::particles::SequenceShape {
            views: visual.sequence.num_views as i16,
            frames: 0,
            ticks_per_frame: visual.sequence.ticks_per_frame,
        };
        let scale = definition.scale;
        let field = crate::particles::ParticleField::for_map_on(
            definition,
            shape,
            weather_density(replay, eye),
            random,
        );
        let wind = map
            .tag(b"mesh", map.mesh.mesh_id)
            .and_then(|m| {
                Some(mandrake_common::FourCC::new(
                    m.get(0xe4..0xe8)?.try_into().ok()?,
                ))
            })
            .filter(|id| !matches!(u32::from_be_bytes(id.0), 0 | 0xffff_ffff))
            .and_then(|id| crate::particles::LocalWind::new_on(&map.tag(b"wind", id)?, random));
        let mut w = Self {
            field,
            wind,
            visual,
            flags,
            scale,
            sprites: None,
            tick: replay.tick().saturating_sub(WEATHER_WARM_UP_TICKS),
            fraction: FRACTION_ONE,
        };
        w.follow(replay, eye, random);
        info!("TFL weather: part {tag}, sequence {index}");
        Some(w)
    }

    pub(super) fn follow(&mut self, replay: &TflReplay, eye: (i32, i32), random: &mut LocalRandom) {
        let now = replay.tick();
        if now <= self.tick {
            return;
        }
        let density = weather_density(replay, eye);
        for _ in self.tick..now {
            if let Some(w) = self.wind.as_mut() {
                std::mem::swap(w.random_mut(), random);
                w.update(1);
                std::mem::swap(w.random_mut(), random);
            }
            let wind = self
                .wind
                .as_ref()
                .map(crate::particles::LocalWind::velocity);
            std::mem::swap(self.field.random_mut(), random);
            self.field.update(1, density, wind);
            std::mem::swap(self.field.random_mut(), random);
        }
        self.tick = now;
    }

    #[cfg(all(test, feature = "slow-tests"))]
    pub(super) fn billboards(
        &self,
        camera: &Camera,
        size: (u32, u32),
        cells_across: (u32, u32),
        cells: &[mandrake_tag::tfl::TflCell],
        atlas: &mandrake_render::TextureAtlas,
    ) -> Vec<BillboardInstance> {
        let (view, region) = tfl_region_parts(camera, size, (0, 0), cells_across, cells);
        self.billboards_in(camera, &view, &region, cells_across, atlas)
    }

    pub(super) fn billboards_in(
        &self,
        camera: &Camera,
        view: &mandrake_view::view_region::RegionView,
        region: &mandrake_view::view_region::ViewRegion,
        (cols, rows): (u32, u32),
        atlas: &mandrake_render::TextureAtlas,
    ) -> Vec<BillboardInstance> {
        let Some(sprites) = self.sprites.as_ref() else {
            return Vec::new();
        };
        let frame = world_frame((cols, rows));
        let surfaces = self.field.surfaces(
            view,
            region,
            sprites,
            self.fraction - FRACTION_ONE,
            self.wind
                .as_ref()
                .map(crate::particles::LocalWind::velocity),
        );
        sprites.instances(
            &surfaces,
            atlas,
            frame,
            camera.view_axes(),
            sprites.shade(Default::default()),
        )
    }

    pub(super) fn make_sprites(&mut self, atlas: &mandrake_render::TextureAtlas) {
        self.sprites = Some(crate::particles::ParticleSprites::with_pixel_scale(
            &self.visual,
            crate::sprite_manager::frame_flags(&self.flags, self.visual.frames.len().max(1)),
            self.scale,
            crate::media::CoreRef::default(),
            |index| crate::sprite_manager::atlas_anchor(atlas, index),
            crate::tfl_objects::TFL_SPRITE_SCALE,
        ));
    }
}

pub(crate) fn world_frame((cols, rows): (u32, u32)) -> mandrake_view::model_surfaces::WorldFrame {
    mandrake_view::model_surfaces::WorldFrame {
        half_width: cols as f32 * TFL_CELL_SIZE * 0.5,
        half_height: rows as f32 * TFL_CELL_SIZE * 0.5,
    }
}

pub(crate) fn tfl_region(
    camera: &Camera,
    size: (u32, u32),
    (cols, rows): (u32, u32),
    cells: &[mandrake_tag::tfl::TflCell],
) -> mandrake_view::view_region::ViewRegion {
    tfl_region_parts(camera, size, (0, 0), (cols, rows), cells).1
}

pub(super) fn tfl_region_parts(
    camera: &Camera,
    size: (u32, u32),
    bars: (i32, i32),
    (cols, rows): (u32, u32),
    cells: &[mandrake_tag::tfl::TflCell],
) -> (
    mandrake_view::view_region::RegionView,
    mandrake_view::view_region::ViewRegion,
) {
    let view = crate::region_view::region_view_in(camera, world_frame((cols, rows)), size, bars);
    let vertex = |c: i32, r: i32| {
        let (c, r) = (c.clamp(0, cols as i32 - 1), r.clamp(0, rows as i32 - 1));
        let z = cells
            .get(r as usize * cols as usize + c as usize)
            .map_or(0, |cell| {
                let z = i32::from(cell.physical_height);
                if cell.flags & 1 != 0 { z.max(0) } else { z }
            });
        [(c << 10) as f32, (r << 10) as f32, z as f32]
    };
    let trig = mandrake_tfl_sim::trig::trig();
    let region = mandrake_view::view_region::build_tfl_view_region(
        &view,
        observer_view(camera, (cols, rows)).facing,
        (cols as i32, rows as i32),
        (&trig.cosine, &trig.sine),
        &vertex,
    );
    (view, region)
}

pub(super) fn observer_view(camera: &Camera, cells: (u32, u32)) -> TflHudView {
    let o = mandrake_view::camera::ObserverController::from_camera(camera);
    TflHudView::of_observer(o.origin, o.yaw, (cells.0 as i32, cells.1 as i32))
}

pub(super) fn weather_density(replay: &TflReplay, (x, y): (i32, i32)) -> u16 {
    replay
        .sim()
        .and_then(|s| {
            let mesh = &s.data.mesh;
            s.particles
                .as_ref()?
                .density(x, y, mesh.cell_width as i16, mesh.cell_height as i16)
        })
        .unwrap_or(0)
}

pub(super) const OBJECT_FLIPPED: u32 = 0x4_0000;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TflMarkers {
    pub(crate) framed: Vec<TflFrame>,
    pub(crate) band: Option<PixelRect>,
    pub(crate) gesture: Option<crate::tfl_input::Flick>,
    pub(crate) ground: Vec<crate::move_marker::LocalSprite>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TflFrame {
    pub(crate) object: usize,
    pub(crate) monster: bool,
    pub(crate) hovered_only: bool,
    pub(crate) frame: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Framed {
    #[allow(dead_code)]
    pub(super) object: usize,
    pub(super) position: [f32; 3],
    pub(super) bounds: ObjectBounds,
    pub(super) flipped: bool,
    pub(super) monster: Option<TflMonsterOverlay>,
    pub(super) hovered_only: bool,
    pub(super) frame: bool,
    pub(super) submerged: bool,
}

pub(super) fn framed_of(
    units: &[crate::world_view::ViewUnit],
    replay: &TflReplay,
    frame: &TflFrame,
) -> Option<(ObjectBounds, Option<TflMonsterOverlay>)> {
    if !frame.monster {
        let s = replay.sim()?.objects.get(frame.object)?;
        let bounds = ObjectBounds {
            half_width: s.radius,
            bottom: s.bottom,
            top: s.top,
        };
        return Some((bounds, None));
    }
    let i = units
        .binary_search_by_key(&(frame.object as u32), |u| u.id)
        .ok()?;
    let unit = &units[i];
    let pick = unit.pick?;
    let overlay = TflMonsterOverlay {
        eval: u32::from(pick.evaluation),
        flags: unit.monster?.flags_8,
        vitality: pick.vitality?,
    };
    Some((pick.bounds, Some(overlay)))
}

pub(super) const RULES: &ClientRules = &ClientRules::TFL;

pub(super) fn in_water(
    sim: &mandrake_tfl_sim::TflSim,
    cell: Option<&mandrake_tag::tfl::TflCell>,
    x: i32,
    y: i32,
) -> bool {
    crate::world_assembly::in_water(RULES, cell.map(|c| c.flags), || {
        matches!(sim.media_pixel(x >> 6, y >> 6), Ok(true))
    })
}

pub(super) fn reflection_tint(media: Option<&[u8]>) -> [u8; 8] {
    use mandrake_view::media::{ENGINE_SHADING_SLOTS, ShadingSlot, build_tinting_shader};
    let slot3 = media
        .and_then(ShadingSlot::media_reflection)
        .unwrap_or(ENGINE_SHADING_SLOTS[3]);
    build_tinting_shader(slot3, 0, [0; 3], slot3)
}

pub(super) fn reflection_ripple(
    waves: Option<&crate::tfl_landscape::Waves>,
    time: FrameTime,
    o: &DrawnObject,
    still: bool,
) -> i32 {
    match waves {
        Some(w) if still => w.offset_at(time, o.world[0], o.world[1])[2],
        _ => 0,
    }
}

impl TflScene {
    pub(crate) fn model_pick(&self) -> &crate::tfl_models::ModelPick {
        self.models.pick()
    }

    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        config: &RenderPipelineConfig,
        interface_format: wgpu::TextureFormat,
        map: &TflMap,
        replay: Option<&TflReplay>,
    ) -> Self {
        let reflection_tint = reflection_tint(
            map.tfl_mesh
                .media_tag
                .and_then(|id| map.tag(b"medi", id))
                .as_deref(),
        );
        info!(
            "TFL reflections' shading (k, p, q, r): {:?}",
            &reflection_tint[..4]
        );
        let mut terrain_renderer = TerrainRenderer::new(device, queue, config);
        terrain_renderer.enable_tfl_buckets(device);
        let model_renderer = ModelRenderer::new(device, queue, config);
        let billboard_renderer =
            BillboardRenderer::with_interface_format(device, queue, config, interface_format);
        let cells = replay
            .and_then(TflReplay::cells)
            .unwrap_or(&map.tfl_mesh.cells);
        let terrain_mesh = crate::tfl_landscape::tfl_terrain_mesh(device, map, cells);
        let waves = crate::tfl_landscape::TflWaves::new(map, cells);
        let mut models = TflModels::load(device, &model_renderer, map, reflection_tint);
        models.prepare(
            device,
            queue,
            &model_renderer,
            FrameTime::whole(replay.map_or(0, TflReplay::tick)),
        );
        let ground = map.texture.as_ref().map(|tex| {
            let mut texels = tfl_landscape_texels(tex);
            let rgba = texels.rgba_tracking(&[]);
            let texture = terrain_renderer.create_landscape_texture(
                device,
                queue,
                texels.width,
                texels.height,
                &rgba,
            );
            let deferred_tiles = tfl_deferred_tiles(
                cells,
                (map.tfl_mesh.cell_width, map.tfl_mesh.cell_height),
                texels.width,
                texels.height,
            );
            TflGround {
                stains: TflStains::new(map, texels),
                texture,
                static_shadows: Vec::new(),
                dynamic_shadows: Vec::new(),
                static_grid: crate::myth2_rig::StaticShadowGridCache::default(),
                overlay_diff_scratch: mandrake_view::landscape::OverlayDiffScratch::default(),
                upload: crate::myth2_rig::LandscapeUpload::default(),
                deferred_tiles,
                pending_dirty: Vec::new(),
                dirty_scratch: Vec::new(),
            }
        });
        let mut sprites = match replay {
            Some(r) => {
                let mut sprites = TflSprites::new(map);
                for &(coll, seq, look) in r.shapes() {
                    sprites.preload(map, coll, seq, look);
                }
                for o in crate::world_view::tfl::objects(r, FRACTION_ONE) {
                    sprites.decode(map, &o);
                }
                sprites
            }
            None => tfl_sprites(map, LOCAL_TEAM),
        };
        let mut atlas_images = 0;
        sprites.take_grown(&mut atlas_images);
        let atlas = create_atlas_from_images_with_offsets(
            device,
            queue,
            &billboard_renderer.texture_bind_group_layout,
            &sprites.out.images,
            &sprites.out.offsets,
        );
        Self {
            terrain_renderer,
            model_renderer,
            billboard_renderer,
            terrain_mesh,
            waves,
            ground,
            models,
            sprites,
            atlas,
            atlas_images,
            drawn: Vec::new(),
            cell_flags: cells.to_vec(),
            ground_tick: replay.map(TflReplay::tick),
            ground_version: 0,
            translucent_batch: TranslucentBatch::new(device),
            first_pass_batch: TranslucentBatch::new(device),
            prepared: None,
            cells: (map.tfl_mesh.cell_width, map.tfl_mesh.cell_height),
            model_reflections: mandrake_render::ReflectionBatch::new(device),
            reflection_tint,
            ripple: crate::tfl_landscape::Waves::of(map),
            ground_glow: true,
            glow: Vec::new(),
            lights: Vec::new(),
            fires: None,
            interface_colors: None,
            markers: TflMarkers::default(),
            framed: Vec::new(),
            weather: None,
            weather_tried: false,
            look: TflLook::tfl_1_5(),
            reflection_edge: None,
            detail_applied: false,
            water: None,
            water_followed: false,
            water_time: FrameTime::whole(0),
            water_clock_override: None,
            local: None,
            local_tried: false,
            fixed_frames: true,
            glide: false,
            bolts: TflBolts::new(),
            bolts_random: LocalRandom::new(0),
            view_size: FIRST_VIEW_SIZE,
            render_size: (config.width, config.height),
            pending_static_shadows: None,
            pending_dynamic_shadows: None,
            applied_static_version: None,
            applied_dynamic_version: None,
            glow_version: 0,
            glow_scratch: Vec::new(),
            sight_cache: None,
            lit_projectiles: std::collections::HashSet::new(),
            lit_projectiles_version: None,
            view_region_cache: TflViewRegionCache::default(),
            live_cache: crate::world_view::tfl::TflLiveCache::default(),
            tick_cache: TflTickCache::default(),
            shadow_cache: TflShadowCache::default(),
            dynamic_objects_scratch: Vec::new(),
            dynamic_scenery_shadows_scratch: Vec::new(),
            dynamic_shadows_scratch: Vec::new(),
            dynamic_drawn_scratch: Vec::new(),
            rippling_drawn_scratch: Vec::new(),
            local_ground_scratch: Vec::new(),
            fire_lights_scratch: Vec::new(),
        }
    }

    pub(crate) fn consumed(&self) -> (usize, usize, usize, usize) {
        let (stains, marks) = self
            .ground
            .as_ref()
            .map_or((0, 0), |g| (g.stains.painted, g.stains.marks_painted));
        let (orders, starts) = self.local.as_ref().map_or((0, 0), TflLocal::consumed);
        (stains, marks, orders, starts)
    }

    pub(crate) fn set_glide(&mut self, smoothed: bool) {
        self.glide = smoothed;
    }

    pub(crate) fn take_local_sounds(&mut self) -> Vec<mandrake_sim::combat::SequenceSound> {
        self.local
            .as_mut()
            .map(TflLocal::take_waiting_sounds)
            .unwrap_or_default()
    }

    pub(crate) fn set_frame_per_prepare(&mut self) {
        self.fixed_frames = false;
        if let Some(l) = self.local.as_mut() {
            l.fixed_frames = false;
        }
    }

    pub(crate) fn set_look(&mut self, look: TflLook) {
        self.look = look;
        self.prepared = None;
        self.detail_applied = false;
        self.water_followed = false;
    }

    pub(crate) fn set_capture_clock(
        &mut self,
        fog_seconds: f32,
        water_seconds: f64,
        water_dt: f32,
        flush_water: bool,
    ) {
        self.look.fog_seconds_override = Some(fog_seconds);
        self.water_clock_override = Some((water_seconds, water_dt, flush_water));
    }

    pub(super) fn follow_water(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &TflMap,
    ) {
        if std::mem::replace(&mut self.water_followed, true) {
            return;
        }
        self.water = self.look.water.as_ref().and_then(|settings| {
            crate::tfl_water::TflWater::new(
                &crate::tfl_water::WaterGpu {
                    device,
                    queue,
                    terrain: &self.terrain_renderer,
                    billboards: &self.billboard_renderer,
                },
                map,
                &self.cell_flags,
                settings,
                self.ground.as_ref().map(|g| &g.stains.texels),
            )
        });
    }

    #[cfg(all(test, feature = "slow-tests"))]
    pub(crate) fn has_water(&self) -> bool {
        self.water.is_some()
    }

    pub(super) fn follow_soft_edge(&mut self, device: &wgpu::Device, (w, h): (u32, u32)) {
        if !self.look.view.reflection_soft_edge {
            self.reflection_edge = None;
            return;
        }
        match &mut self.reflection_edge {
            Some((size, _)) if *size == (w, h) => {}
            Some((size, edge)) => {
                edge.resize(device, w, h);
                *size = (w, h);
            }
            None => {
                let config = RenderPipelineConfig {
                    width: w,
                    height: h,
                    ..self.terrain_renderer.config.clone()
                };
                self.reflection_edge = Some((
                    (w, h),
                    mandrake_render::ReflectionEdge::new(device, &config),
                ));
            }
        }
    }

    #[cfg(all(test, feature = "slow-tests"))]
    pub(crate) fn framed_objects(&self) -> Vec<(usize, bool)> {
        self.framed.iter().map(|f| (f.object, f.frame)).collect()
    }

    pub(crate) fn set_markers(
        &mut self,
        colors: Option<&InterfaceColorTable>,
        markers: TflMarkers,
    ) {
        if self.interface_colors.is_none() {
            self.interface_colors = colors.cloned();
        }
        if markers.framed != self.markers.framed || markers.ground != self.markers.ground {
            self.prepared = None;
        }
        self.markers = markers;
    }

    pub(crate) fn set_view_size(&mut self, size: (u32, u32)) {
        if self.view_size != size || self.render_size != size {
            self.view_size = size;
            self.render_size = size;
            self.prepared = None;
        }
    }

    pub(crate) fn cached_live_history(
        &self,
        replay: &TflReplay,
    ) -> Option<&crate::world_view::tfl::ObjectHistory> {
        self.live_cache
            .matches(replay)
            .then(|| self.live_cache.live_history())
    }

    pub(crate) fn cached_live_pick_view(
        &mut self,
        replay: &TflReplay,
        fraction: i32,
    ) -> crate::world_view::WorldView {
        self.live_cache.ensure(replay);
        self.live_cache.pick_view(replay, fraction)
    }

    pub(crate) fn view_outline(
        &self,
        camera: &Camera,
        size: (u32, u32),
    ) -> crate::minimap::OutlineView {
        if let Some(entry) =
            self.view_region_cache
                .get(camera, size, (0, 0), self.cells, self.ground_version)
        {
            if let Some(outline) = entry.outline.as_ref() {
                return outline.clone();
            }
            return crate::tfl_minimap::view_outline_from_parts(
                &entry.view,
                &entry.region,
                self.cells,
                &self.cell_flags,
            );
        }
        crate::tfl_minimap::view_outline(camera, size, self.cells, &self.cell_flags)
    }

    pub(crate) fn ground_version(&self) -> u64 {
        self.ground_version
    }

    pub(crate) fn view_outline_cached(
        &mut self,
        camera: &Camera,
        size: (u32, u32),
    ) -> &crate::minimap::OutlineView {
        self.view_region_cache.resolve_outline(
            camera,
            size,
            (0, 0),
            self.cells,
            self.ground_version,
            &self.cell_flags,
        )
    }

    pub(super) fn eye_world(&self, camera: &Camera) -> (i32, i32) {
        let [ex, _, ez] = camera.eye_position();
        let half_w = self.cells.0 as f32 * TFL_CELL_SIZE * 0.5;
        let half_d = self.cells.1 as f32 * TFL_CELL_SIZE * 0.5;
        (
            ((half_w - ex) * WORLD_PER_RENDER_UNIT) as i32,
            ((ez + half_d) * WORLD_PER_RENDER_UNIT) as i32,
        )
    }

    pub(crate) fn local_random_mut(&mut self) -> &mut LocalRandom {
        shared_random(&mut self.local, &mut self.ground, &mut self.bolts_random)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_changed(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &TflMap,
        replay: Option<&TflReplay>,
        camera: &Camera,
        world: u64,
        fraction: i32,
    ) {
        if self
            .prepared
            .as_ref()
            .is_some_and(|(w, c, f)| *w == world && c == camera && *f == fraction)
        {
            return;
        }
        self.prepare(device, queue, map, replay, camera, fraction);
        self.prepared = Some((world, camera.clone(), fraction));
    }

    pub(super) fn follow_ground(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        replay: Option<&TflReplay>,
    ) {
        let Some(r) = replay else {
            return;
        };
        if self.ground_tick == Some(r.tick()) {
            return;
        }
        self.ground_tick = Some(r.tick());
        let Some(cells) = r.cells().filter(|c| c.len() == self.cell_flags.len()) else {
            return;
        };
        if cells == self.cell_flags.as_slice() {
            return;
        }
        let changed = crate::tfl_landscape::changed_ground(&self.cell_flags, cells, self.cells);
        self.cell_flags.copy_from_slice(cells);
        self.ground_version = self.ground_version.wrapping_add(1);
        if changed.is_empty() {
            return;
        }
        info!(
            "TFL landscape: {} vertices moved at tick {}",
            changed.len(),
            r.tick()
        );
        let moved: Vec<(u32, [f32; 3])> = changed
            .iter()
            .map(|&(i, z)| (i, crate::tfl_landscape::ground_position(i, z, self.cells)))
            .collect();
        self.terrain_mesh.move_ground_vertices(queue, &moved);
        if let Some(w) = self.waves.as_mut() {
            w.set_ground(&changed);
        }
        if let Some(w) = self.water.as_mut() {
            w.follow_ground(device, queue, &self.cell_flags);
        }
        if let Some(g) = self.ground.as_mut() {
            let vw = self.cells.0 + 1;
            for &(i, z) in &changed {
                let c = (i % vw).min(self.cells.0 - 1);
                let r = (i / vw).min(self.cells.1 - 1);
                g.deferred_tiles.expand_cell_y(
                    c,
                    r,
                    self.cells.0,
                    self.cells.1,
                    z as f32 / WORLD_PER_RENDER_UNIT,
                );
            }
        }
    }

    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &TflMap,
        replay: Option<&TflReplay>,
        camera: &Camera,
        fraction: i32,
    ) {
        let eye = self.eye_world(camera);
        let time = replay.map_or(0, TflReplay::tick);
        let frame_time = replay.map_or(FrameTime::whole(0), |r| r.time_at(fraction));
        self.follow_water(device, queue, map);
        self.follow_ground(device, queue, replay);
        self.water_time = frame_time;
        if let Some(r) = replay {
            self.live_cache.ensure(r);
        }
        if let (Some(w), Some(r)) = (self.water.as_mut(), replay)
            && w.has_ripples()
            && let Some(sim) = r.sim()
        {
            let water_view = crate::world_view::WorldView {
                tick: r.tick(),
                engine_stopped: r.stop().is_some(),
                units: crate::world_view::tfl::units_for_water_cached(
                    sim,
                    &self.live_cache,
                    r.cells_across(),
                    fraction,
                ),
                ..crate::world_view::WorldView::default()
            };
            w.gather(&water_view);
        }
        if let Some(r) = replay.filter(|_| !self.local_tried) {
            self.local_tried = true;
            self.local = TflLocal::new(map, r, &mut self.sprites, false);
        }
        if let Some(r) = replay.filter(|r| self.local.is_none() && r.has_local_group_starts()) {
            self.local = TflLocal::new(map, r, &mut self.sprites, true);
            if let Some(l) = self.local.as_mut() {
                let held = match self.ground.as_mut() {
                    Some(g) => &mut g.stains.random,
                    None => &mut self.bolts_random,
                };
                std::mem::swap(l.local.random_mut(), held);
            }
        }
        if let (Some(l), Some(r)) = (self.local.as_mut(), replay) {
            l.fixed_frames = self.fixed_frames;
            l.load_started(map, r, &mut self.sprites);
        }
        if let Some(r) = replay {
            self.paint_ground(map, r);
        }
        if let Some(w) = self.waves.as_mut() {
            w.update(queue, &mut self.terrain_mesh, frame_time);
        }
        if let Some(sim) = replay.and_then(TflReplay::sim) {
            self.models
                .follow(device, &self.model_renderer, map, sim.model_instances());
        }
        self.models
            .prepare(device, queue, &self.model_renderer, frame_time);
        self.models.sort(
            device,
            queue,
            &mut self.translucent_batch,
            &mut self.first_pass_batch,
            camera,
        );
        self.models
            .reflect(device, queue, &mut self.model_reflections, camera);

        let cull_enabled = self.render_size.0 > 0 && self.render_size.1 > 0;
        let (cull_region_ver, cull_frustum) = if cull_enabled {
            let entry = self.view_region_cache.resolve(
                camera,
                self.render_size,
                (0, 0),
                self.cells,
                self.ground_version,
                &self.cell_flags,
            );
            (entry.version, Some(entry.frustum))
        } else {
            (0, None)
        };

        self.framed.clear();
        self.dynamic_objects_scratch.clear();
        self.dynamic_scenery_shadows_scratch.clear();
        self.dynamic_shadows_scratch.clear();
        self.local_ground_scratch.clear();

        if let Some(r) = replay {
            self.prepare_replay_objects(map, r, fraction, cull_region_ver, cull_frustum);
        } else {
            let (cols, rows) = self.cells;
            let cells = &self.cell_flags;
            let cell_at = |(x, y): (i32, i32)| {
                let (c, r) = (x >> 10, y >> 10);
                (c >= 0 && r >= 0 && (c as u32) < cols && (r as u32) < rows)
                    .then(|| cells.get(r as usize * cols as usize + c as usize))
                    .flatten()
            };
            self.dynamic_objects_scratch
                .reserve(self.sprites.out.sprites.len());
            for o in &self.sprites.out.sprites {
                let cell = cell_at((o.world[0], o.world[1])).map(|c| c.flags);
                let rule = ObjectRule {
                    reflected: ObjectRule::reflects(RULES, cell),
                    ..ObjectRule::PLAIN
                };
                self.dynamic_objects_scratch.push((*o, rule, true));
            }
        }

        for l in &self.markers.ground {
            if let Some(o) = self
                .sprites
                .local_sprite(map, l.collection, l.sequence, l.point)
            {
                self.local_ground_scratch.push((o, ObjectRule::PLAIN));
            }
        }
        if let Some(r) = replay {
            self.follow_effects(map, r, camera, (eye, fraction));
        }
        self.grow_atlas(device, queue);

        let axes = camera.view_axes();
        let rows = EngineViewRows::from_camera_axes(axes.0, axes.1, axes.2);

        self.glow_scratch.clear();
        if let (true, Some(_), Some(sim)) = (
            self.ground_glow,
            self.ground.as_ref(),
            replay.and_then(TflReplay::sim),
        ) {
            if let Some(l) = self.local.as_ref()
                && let Some(sprites) = l.sprites.as_ref().filter(|s| s.has_overlays())
            {
                let engine_eye = world_frame(self.cells)
                    .to_engine(camera.eye_position())
                    .map(|c| c as i32);
                sprites.overlays_into(&l.surfaces, engine_eye, rows.depth, &mut self.glow_scratch);
            }
            self.glow_scratch.extend(
                self.bolts
                    .overlays(&|x, y| sim.mesh_height(x, y).map_or(0, |h| i32::from(h as i16))),
            );
        }
        if self.glow_scratch != self.glow {
            std::mem::swap(&mut self.glow, &mut self.glow_scratch);
            self.glow_version = self.glow_version.wrapping_add(1);
        }

        if self.ground.is_some() && replay.and_then(TflReplay::sim).is_some() {
            let static_ver = (
                self.shadow_cache.static_version,
                if self.dynamic_scenery_shadows_scratch.is_empty() {
                    0
                } else {
                    self.shadow_cache.dynamic_version
                },
            );
            if self.applied_static_version != Some(static_ver) {
                let a = &self.tick_cache.static_scenery_shadows;
                let b = &self.dynamic_scenery_shadows_scratch;
                let mut scenery = Vec::with_capacity(a.len() + b.len());
                let (mut ia, mut ib) = (0usize, 0usize);
                while ia < a.len() && ib < b.len() {
                    if a[ia].0 <= b[ib].0 {
                        scenery.push(a[ia].1.clone());
                        ia += 1;
                    } else {
                        scenery.push(b[ib].1.clone());
                        ib += 1;
                    }
                }
                while ia < a.len() {
                    scenery.push(a[ia].1.clone());
                    ia += 1;
                }
                while ib < b.len() {
                    scenery.push(b[ib].1.clone());
                    ib += 1;
                }
                self.pending_static_shadows = Some(scenery);
                self.applied_static_version = Some(static_ver);
            }
            let dynamic_ver = (
                self.shadow_cache.static_version,
                self.shadow_cache.dynamic_version,
                self.glow_version,
            );
            if self.applied_dynamic_version != Some(dynamic_ver) {
                let a = &self.tick_cache.static_unit_shadows;
                let b = &self.dynamic_shadows_scratch;
                let mut dynamic = Vec::with_capacity(a.len() + b.len() + self.glow.len());
                let (mut ia, mut ib) = (0usize, 0usize);
                while ia < a.len() && ib < b.len() {
                    if a[ia].0 <= b[ib].0 {
                        dynamic.push(a[ia].1.clone());
                        ia += 1;
                    } else {
                        dynamic.push(b[ib].1.clone());
                        ib += 1;
                    }
                }
                while ia < a.len() {
                    dynamic.push(a[ia].1.clone());
                    ia += 1;
                }
                while ib < b.len() {
                    dynamic.push(b[ib].1.clone());
                    ib += 1;
                }
                dynamic.extend(self.glow.iter().cloned());
                self.pending_dynamic_shadows = Some(dynamic);
                self.applied_dynamic_version = Some(dynamic_ver);
            }
        }

        self.follow_lights(map, replay, camera);

        self.build_drawn_billboards(
            replay.is_some(),
            eye,
            axes,
            &rows,
            time,
            frame_time,
            cull_region_ver,
            cull_frustum,
        );
    }

    fn prepare_replay_objects(
        &mut self,
        map: &TflMap,
        r: &TflReplay,
        fraction: i32,
        cull_region_ver: u64,
        cull_frustum: Option<TflViewFrustum>,
    ) {
        let tick = r.tick();
        let observer = r.observer();
        if self
            .sight_cache
            .as_ref()
            .is_none_or(|(t, o, _)| *t != tick || *o != observer)
        {
            let computed = r
                .sim()
                .and_then(|s| crate::world_view::tfl::film_sight(s, observer));
            self.sight_cache = Some((tick, observer, computed));
        }

        let interp_enabled = crate::sprite_interp::enabled();
        let glides = self.glide && interp_enabled && glide_allowed();
        let has_ground = self.ground.is_some();
        let detail = self.look.detail_shadows();
        self.shadow_cache.begin_detail(detail);

        let tick_key = TflTickCacheKey {
            live_version: self.live_cache.version(),
            ground_version: self.ground_version,
            observer,
            glides,
            interp_enabled,
            has_ground,
            detail_shadows: detail,
        };

        let (cols, rows_count) = self.cells;
        let sim = r.sim();

        if self.tick_cache.key != Some(tick_key) {
            self.tick_cache.static_objects.clear();
            self.tick_cache.static_scenery_shadows.clear();
            self.tick_cache.static_unit_shadows.clear();
            self.tick_cache.dynamic_entries.clear();
            self.tick_cache.visible_static_key = None;

            let mut static_shadow_slot = 0usize;
            let mut static_shadows_changed = false;
            let sight = self.sight_cache.as_ref().and_then(|(_, _, s)| s.as_ref());

            for (live_index, &(_id, ref base)) in self.live_cache.live_slice().iter().enumerate() {
                let moving_slot = self.live_cache.moving_slot(live_index);
                let obj_index = base.object as usize;
                let has_stride = glides && r.stride(obj_index).is_some();
                let is_doubled = self.sprites.is_doubled(base.collection, base.sequence);
                let decoded_state = self.sprites.has_sequence(base);
                let live_obj = sim.and_then(|s| s.objects.get(obj_index));
                let doubled_varies = if is_doubled && interp_enabled && moving_slot.is_none() {
                    let f0 = self.sprites.doubled_frame(base, live_obj, 0);
                    let f1 = self.sprites.doubled_frame(base, live_obj, FRACTION_ONE);
                    f0 != f1
                } else {
                    false
                };
                let is_dynamic = moving_slot.is_some()
                    || has_stride
                    || doubled_varies
                    || decoded_state.is_none();

                if is_dynamic {
                    self.tick_cache.dynamic_entries.push(DynamicTickEntry {
                        live_index,
                        moving_slot,
                        has_stride,
                    });
                    continue;
                }

                if decoded_state == Some(false) {
                    continue;
                }

                let flags = base.flags;
                let [x, y, _] = base.world;
                let seen = match sight {
                    Some(s) => {
                        let cell = (x >> 10, y >> 10);
                        RULES.sight.rule(flags, s.bits_at((x, y)), s.explored(cell))
                    }
                    None => Some(true),
                };
                let (c, row_i) = (x >> 10, y >> 10);
                let cell =
                    (c >= 0 && row_i >= 0 && (c as u32) < cols && (row_i as u32) < rows_count)
                        .then(|| {
                            self.cell_flags
                                .get(row_i as usize * cols as usize + c as usize)
                        })
                        .flatten();
                let rule = ObjectRule::of(RULES, flags, seen, cell.map(|c| c.flags), || {
                    sim.is_some_and(|s| in_water(s, cell, x, y))
                })
                .map(|rule| {
                    if rule.reflected {
                        rule.under_model(self.models.pick().height_at(x, y), base.world[2])
                    } else {
                        rule
                    }
                });
                let Some(rule) = rule else {
                    continue;
                };

                let mut drawn = *base;
                if is_doubled {
                    drawn.frame = self.sprites.doubled_frame(&drawn, live_obj, FRACTION_ONE);
                }
                let still = live_obj.is_none_or(|live| live.velocity == [0; 3]);

                if let (true, Some(sim)) = (has_ground, sim)
                    && let Some(key) = TflShadowCache::key_for(sim, &drawn, &rule)
                {
                    let sprites = &self.sprites;
                    let (shadow, changed) =
                        self.shadow_cache
                            .resolve_static(static_shadow_slot, key, || {
                                shadow_shape_of(sprites, &drawn, detail)
                            });
                    static_shadow_slot += 1;
                    static_shadows_changed |= changed;
                    if let Some(s) = shadow {
                        if live_obj.is_some_and(|o| o.kind == 1) {
                            self.tick_cache
                                .static_scenery_shadows
                                .push((drawn.object, s));
                        } else {
                            self.tick_cache.static_unit_shadows.push((drawn.object, s));
                        }
                    }
                }

                self.tick_cache
                    .static_objects
                    .push(StaticTickObject { drawn, rule, still });
            }

            if has_ground {
                self.shadow_cache
                    .finish_static(static_shadow_slot, static_shadows_changed);
            }
            self.tick_cache.key = Some(tick_key);
            self.tick_cache.version = self.tick_cache.version.wrapping_add(1);
        }

        let sight = self.sight_cache.as_ref().and_then(|(_, _, s)| s.as_ref());
        let cells_across = r.cells_across();
        let cull_region = cull_frustum
            .and_then(|_| self.view_region_cache.get_by_version(cull_region_ver))
            .map(|e| &e.region);

        let mut dyn_shadow_slot = 0usize;
        let mut dyn_shadows_changed = false;
        self.dynamic_objects_scratch
            .reserve(self.tick_cache.dynamic_entries.len());

        for entry in &self.tick_cache.dynamic_entries {
            let mut drawn = self.live_cache.interpolate_one(
                entry.live_index,
                entry.moving_slot,
                cells_across,
                fraction,
            );
            let flags = drawn.flags;
            let [x, y, _] = drawn.world;
            let obj_index = drawn.object as usize;
            let seen = match sight {
                Some(s) => {
                    let cell = (x >> 10, y >> 10);
                    RULES.sight.rule(flags, s.bits_at((x, y)), s.explored(cell))
                }
                None => Some(true),
            };
            let (c, row_i) = (x >> 10, y >> 10);
            let cell = (c >= 0 && row_i >= 0 && (c as u32) < cols && (row_i as u32) < rows_count)
                .then(|| {
                    self.cell_flags
                        .get(row_i as usize * cols as usize + c as usize)
                })
                .flatten();
            let rule = ObjectRule::of(RULES, flags, seen, cell.map(|c| c.flags), || {
                sim.is_some_and(|s| in_water(s, cell, x, y))
            })
            .map(|rule| {
                if rule.reflected {
                    rule.under_model(self.models.pick().height_at(x, y), drawn.world[2])
                } else {
                    rule
                }
            });
            let Some(rule) = rule else {
                continue;
            };

            if entry.has_stride {
                glide(&mut drawn, r, fraction);
            }

            let visible = match (cull_region, cull_frustum) {
                (Some(reg), Some(frustum)) => object_in_view(
                    reg,
                    &frustum,
                    &drawn,
                    rule.reflected,
                    self.sprites.cull_bounds(drawn.collection, drawn.sequence),
                    0.0,
                ),
                _ => true,
            };

            let live_obj = sim.and_then(|s| s.objects.get(obj_index));
            let shadow_eligible = has_ground
                && sim.is_some()
                && rule.own
                && !drawn.hidden
                && drawn.sequence != 0xff
                && drawn.flags & OBJECT_NO_SHADOW == 0;
            let is_framed = !self.markers.framed.is_empty()
                && self.markers.framed.iter().any(|f| f.object == obj_index);

            if !visible && !shadow_eligible && !is_framed {
                let still = live_obj.is_none_or(|l| l.velocity == [0; 3]);
                self.dynamic_objects_scratch.push((drawn, rule, still));
                continue;
            }

            if visible || is_framed {
                if !self.sprites.decode(map, &drawn) {
                    continue;
                }
                drawn.frame = self.sprites.doubled_frame(&drawn, live_obj, fraction);
            } else if shadow_eligible {
                if self.sprites.has_sequence(&drawn) == Some(false) {
                    continue;
                }
                if self.sprites.has_sequence(&drawn) == Some(true) {
                    drawn.frame = self.sprites.doubled_frame(&drawn, live_obj, fraction);
                }
            }

            if let (true, Some(sim)) = (shadow_eligible, sim)
                && let Some(key) = TflShadowCache::key_for(sim, &drawn, &rule)
            {
                let sprites = &mut self.sprites;
                let (shadow, changed) =
                    self.shadow_cache.resolve_dynamic(dyn_shadow_slot, key, || {
                        if !sprites.decode(map, &drawn) {
                            return None;
                        }
                        let mut adjusted = drawn;
                        adjusted.frame = sprites.doubled_frame(&adjusted, live_obj, fraction);
                        shadow_shape_of(sprites, &adjusted, detail)
                    });
                dyn_shadow_slot += 1;
                dyn_shadows_changed |= changed;
                if let Some(s) = shadow {
                    if live_obj.is_some_and(|o| o.kind == 1) {
                        self.dynamic_scenery_shadows_scratch.push((drawn.object, s));
                    } else {
                        self.dynamic_shadows_scratch.push((drawn.object, s));
                    }
                }
            }

            let still = live_obj.is_none_or(|l| l.velocity == [0; 3]);
            self.dynamic_objects_scratch.push((drawn, rule, still));
        }

        if has_ground {
            self.shadow_cache
                .finish_dynamic(dyn_shadow_slot, dyn_shadows_changed);
        }

        if !self.markers.framed.is_empty()
            && let Some(sim) = sim
        {
            let framed_ids: Vec<usize> = self
                .markers
                .framed
                .iter()
                .filter(|f| f.monster)
                .map(|f| f.object)
                .collect();
            let units = crate::world_view::tfl::framed_units_from_live(
                sim,
                self.live_cache.live_slice(),
                &framed_ids,
            );
            for frame in &self.markers.framed {
                let target = frame.object as i32;
                let found = self
                    .dynamic_objects_scratch
                    .binary_search_by_key(&target, |(o, _, _)| o.object)
                    .ok()
                    .map(|i| {
                        let (o, rule, _) = &self.dynamic_objects_scratch[i];
                        (o.position, o.flags, *rule)
                    })
                    .or_else(|| {
                        self.tick_cache
                            .static_objects
                            .binary_search_by_key(&target, |s| s.drawn.object)
                            .ok()
                            .map(|i| {
                                let s = &self.tick_cache.static_objects[i];
                                (s.drawn.position, s.drawn.flags, s.rule)
                            })
                    });
                if let Some((position, flags, rule)) = found
                    && rule.own
                    && let Some((bounds, monster)) = framed_of(&units, r, frame)
                {
                    self.framed.push(Framed {
                        object: frame.object,
                        position,
                        bounds,
                        flipped: flags & OBJECT_FLIPPED != 0,
                        monster,
                        hovered_only: frame.hovered_only,
                        frame: frame.frame,
                        submerged: rule.in_water,
                    });
                }
            }
            self.framed.sort_by_key(|f| f.object);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_drawn_billboards(
        &mut self,
        has_replay: bool,
        eye: (i32, i32),
        axes: ([f32; 3], [f32; 3], [f32; 3]),
        rows: &EngineViewRows,
        time: u32,
        frame_time: FrameTime,
        cull_region_ver: u64,
        cull_frustum: Option<TflViewFrustum>,
    ) {
        let cull_region = cull_frustum
            .and_then(|_| self.view_region_cache.get_by_version(cull_region_ver))
            .map(|e| &e.region);

        let draw_one = |sprites: &TflSprites,
                        atlas: &mandrake_render::TextureAtlas,
                        ripple_waves: Option<&crate::tfl_landscape::Waves>,
                        reflection_tint: [u8; 8],
                        o: &DrawnObject,
                        rule: ObjectRule,
                        still: bool|
         -> Option<(
            i32,
            BillboardInstance,
            Option<BillboardInstance>,
            ObjectRule,
        )> {
            let reflection = (rule.reflected && !rule.surface_only).then(|| SurfaceReflection {
                surface: 0,
                clip: rule.in_water,
                tint: reflection_tint,
                ripple: reflection_ripple(ripple_waves, frame_time, o, still),
            });
            let frame = ObjectFrame {
                sprites: &TflObjectSprites {
                    sprites,
                    atlas,
                    reflection,
                },
                camera_ground: eye,
                axes,
                tick: time as i32,
                local_time: 0,
                stopped: false,
            };
            let ObjectDraw {
                own: Some(own),
                reflection,
                ..
            } = object_draw(o, &frame, rows)?
            else {
                return None;
            };
            Some((o.object, own, reflection, rule))
        };

        self.dynamic_drawn_scratch.clear();
        for (o, rule, still) in &self.dynamic_objects_scratch {
            if let (Some(reg), Some(frustum)) = (cull_region, cull_frustum)
                && !object_in_view(
                    reg,
                    &frustum,
                    o,
                    rule.reflected,
                    self.sprites.cull_bounds(o.collection, o.sequence),
                    0.0,
                )
            {
                continue;
            }
            if let Some(item) = draw_one(
                &self.sprites,
                &self.atlas,
                self.ripple.as_ref(),
                self.reflection_tint,
                o,
                *rule,
                *still,
            ) {
                self.dynamic_drawn_scratch.push(item);
            }
        }

        self.drawn.clear();
        if has_replay {
            let static_key = (self.tick_cache.version, cull_region_ver, self.atlas_images);
            if self.tick_cache.visible_static_key != Some(static_key) {
                self.tick_cache.visible_static_drawn.clear();
                self.tick_cache.rippling_static_indices.clear();
                let has_ripple = self.ripple.is_some();
                for (idx, s) in self.tick_cache.static_objects.iter().enumerate() {
                    if let (Some(reg), Some(frustum)) = (cull_region, cull_frustum)
                        && !object_in_view(
                            reg,
                            &frustum,
                            &s.drawn,
                            s.rule.reflected,
                            self.sprites
                                .cull_bounds(s.drawn.collection, s.drawn.sequence),
                            0.0,
                        )
                    {
                        continue;
                    }
                    if has_ripple && s.rule.reflected && !s.rule.surface_only && s.still {
                        self.tick_cache.rippling_static_indices.push(idx);
                        continue;
                    }
                    if let Some(item) = draw_one(
                        &self.sprites,
                        &self.atlas,
                        None,
                        self.reflection_tint,
                        &s.drawn,
                        s.rule,
                        s.still,
                    ) {
                        self.tick_cache.visible_static_drawn.push(item);
                    }
                }
                self.tick_cache.visible_static_key = Some(static_key);
            }

            self.rippling_drawn_scratch.clear();
            for &idx in &self.tick_cache.rippling_static_indices {
                let s = &self.tick_cache.static_objects[idx];
                if let Some(item) = draw_one(
                    &self.sprites,
                    &self.atlas,
                    self.ripple.as_ref(),
                    self.reflection_tint,
                    &s.drawn,
                    s.rule,
                    s.still,
                ) {
                    self.rippling_drawn_scratch.push(item);
                }
            }

            let a = &self.tick_cache.visible_static_drawn;
            let b = &self.dynamic_drawn_scratch;
            let c = &self.rippling_drawn_scratch;
            self.drawn
                .reserve(a.len() + b.len() + c.len() + self.local_ground_scratch.len());
            if c.is_empty() {
                let (mut ia, mut ib) = (0usize, 0usize);
                while ia < a.len() && ib < b.len() {
                    if a[ia].0 <= b[ib].0 {
                        self.drawn.push((a[ia].1, a[ia].2, a[ia].3));
                        ia += 1;
                    } else {
                        self.drawn.push((b[ib].1, b[ib].2, b[ib].3));
                        ib += 1;
                    }
                }
                while ia < a.len() {
                    self.drawn.push((a[ia].1, a[ia].2, a[ia].3));
                    ia += 1;
                }
                while ib < b.len() {
                    self.drawn.push((b[ib].1, b[ib].2, b[ib].3));
                    ib += 1;
                }
            } else {
                let (mut ia, mut ib, mut ic) = (0usize, 0usize, 0usize);
                while ia < a.len() || ib < b.len() || ic < c.len() {
                    let ka = a.get(ia).map_or(i32::MAX, |x| x.0);
                    let kb = b.get(ib).map_or(i32::MAX, |x| x.0);
                    let kc = c.get(ic).map_or(i32::MAX, |x| x.0);
                    if ka <= kb && ka <= kc {
                        self.drawn.push((a[ia].1, a[ia].2, a[ia].3));
                        ia += 1;
                    } else if kb <= kc {
                        self.drawn.push((b[ib].1, b[ib].2, b[ib].3));
                        ib += 1;
                    } else {
                        self.drawn.push((c[ic].1, c[ic].2, c[ic].3));
                        ic += 1;
                    }
                }
            }
        } else {
            self.drawn
                .reserve(self.dynamic_drawn_scratch.len() + self.local_ground_scratch.len());
            for item in &self.dynamic_drawn_scratch {
                self.drawn.push((item.1, item.2, item.3));
            }
        }

        for (o, rule) in &self.local_ground_scratch {
            if let Some(item) = draw_one(
                &self.sprites,
                &self.atlas,
                self.ripple.as_ref(),
                self.reflection_tint,
                o,
                *rule,
                true,
            ) {
                self.drawn.push((item.1, item.2, item.3));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        targets: &WorldTargets<'_>,
        size: (u32, u32),
        camera: &Camera,
    ) {
        let lists = self.lists(camera, size);
        self.follow_soft_edge(device, size);
        if let Some(w) = self.water.as_mut() {
            w.before_passes(
                device,
                queue,
                encoder,
                (size, self.water_time),
                self.fixed_frames,
                self.water_clock_override,
            );
        }
        self.look.poll_reloads();
        if !std::mem::replace(&mut self.detail_applied, true) {
            self.terrain_renderer
                .set_detail(device, queue, self.look.detail.as_deref());
        }
        let pending_static = self.pending_static_shadows.take();
        let pending_dynamic = self.pending_dynamic_shadows.take();
        let ground = &mut self.ground;
        let models = &self.models;
        let frame = WorldFrame::prepare(
            device,
            queue,
            &self.terrain_renderer,
            &mut self.billboard_renderer,
            WorldFeed {
                rules: RULES,
                camera,
                size,
                look: self.look.world_look(&self.lights),
                lists,
                shadows: Vec::new(),
            },
            &mut None,
            |_| {
                if let Some(g) = ground.as_mut() {
                    g.upload_changes(
                        device,
                        queue,
                        encoder,
                        camera,
                        size,
                        pending_static,
                        pending_dynamic,
                    );
                }
            },
            || {
                let draws = models.draws();
                WorldModels {
                    category2: draws.clone(),
                    translucent: draws,
                    reflections: models.reflection_draws(),
                    ..Default::default()
                }
            },
        );
        frame.encode(
            &WorldGpu {
                terrain_renderer: &self.terrain_renderer,
                terrain_mesh: &self.terrain_mesh,
                model_renderer: &self.model_renderer,
                billboard_renderer: &self.billboard_renderer,
                atlases: SpriteAtlases {
                    atlas: &self.atlas,
                    team: None,
                },
                category2: &self.first_pass_batch,
                reflections: &self.model_reflections,
                soft_edge: self.reflection_edge.as_ref().map(|(_, edge)| edge),
                translucent: &self.translucent_batch,
                device: Some(device),
            },
            encoder,
            targets,
            self.ground.as_ref().map(|g| &g.texture.bind_group),
            self.water.as_ref().map(crate::tfl_water::TflWater::shading),
            None,
            WorldPasses {
                rule: RULES.pass,
                clear: wgpu::Color::BLACK,
                skip: PassSkips::default(),
            },
            None,
        );
    }

    pub(super) fn paint_ground(&mut self, map: &TflMap, r: &TflReplay) {
        let taken = self
            .local
            .as_mut()
            .map(|l| std::mem::replace(l.local.random_mut(), LocalRandom::new(0)));
        let local = &mut self.local;
        let mut start = |before: Option<u32>, random: &mut LocalRandom| {
            if let Some(l) = local.as_mut() {
                l.start_groups(r, before, random);
            }
        };
        let back = match (self.ground.as_mut(), taken) {
            (Some(g), Some(mut random)) => {
                std::mem::swap(&mut g.stains.random, &mut random);
                g.paint(map, r, &mut start);
                std::mem::swap(&mut g.stains.random, &mut random);
                Some(random)
            }
            (Some(g), None) => {
                g.paint(map, r, &mut |_, _| {});
                None
            }
            (None, Some(mut random)) => {
                start(None, &mut random);
                Some(random)
            }
            (None, None) => None,
        };
        if let (Some(l), Some(random)) = (self.local.as_mut(), back) {
            *l.local.random_mut() = random;
        }
    }

    pub(super) fn follow_lights(
        &mut self,
        map: &TflMap,
        replay: Option<&TflReplay>,
        camera: &Camera,
    ) {
        self.lights.clear();
        let Some(lighting) = self.look.lit().copied() else {
            return;
        };
        let frame = world_frame(self.cells);
        let fires = self
            .fires
            .get_or_insert_with(|| crate::lighting::tfl::TflFires::of(&map.archive));
        let live_ver = replay.map(|_| self.live_cache.version());
        if self.lit_projectiles_version != live_ver {
            self.lit_projectiles.clear();
            if let Some(sim) = replay.and_then(TflReplay::sim) {
                self.lit_projectiles.extend(
                    sim.projectiles
                        .iter()
                        .filter(|(_, p)| p.definition.is_some_and(|d| fires.lights(d)))
                        .map(|(_, p)| p.object),
                );
            }
            self.lit_projectiles_version = live_ver;
        }
        self.fire_lights_scratch.clear();
        if !self.lit_projectiles.is_empty() {
            for &obj_idx in &self.lit_projectiles {
                let target = obj_idx as i32;
                let found = self
                    .dynamic_objects_scratch
                    .binary_search_by_key(&target, |(o, _, _)| o.object)
                    .ok()
                    .map(|i| {
                        let (o, rule, _) = &self.dynamic_objects_scratch[i];
                        (o, *rule)
                    })
                    .or_else(|| {
                        self.tick_cache
                            .static_objects
                            .binary_search_by_key(&target, |s| s.drawn.object)
                            .ok()
                            .map(|i| {
                                let s = &self.tick_cache.static_objects[i];
                                (&s.drawn, s.rule)
                            })
                    });
                if let Some((o, rule)) = found
                    && rule.own
                    && !o.hidden
                    && o.sequence != 0xff
                {
                    self.fire_lights_scratch.push(crate::lighting::fire_light(
                        frame,
                        o.world,
                        lighting.light_intensity,
                    ));
                }
            }
        }
        let (surfaces, sprites) = match self.local.as_ref() {
            Some(l) => (l.surfaces.as_slice(), l.sprites.as_ref()),
            None => (&[][..], None),
        };
        let none = crate::projectile_local::LocalSprites::default();
        self.lights = crate::lighting::scene_lights(
            surfaces,
            sprites.unwrap_or(&none),
            frame,
            camera.eye_position(),
            &self.fire_lights_scratch,
            lighting.light_intensity,
        );
    }

    pub(super) fn follow_effects(
        &mut self,
        map: &TflMap,
        r: &TflReplay,
        camera: &Camera,
        (eye, fraction): ((i32, i32), i32),
    ) {
        let observer = observer_view(camera, self.cells).observer;
        let random = shared_random(&mut self.local, &mut self.ground, &mut self.bolts_random);
        if !self.weather_tried {
            self.weather_tried = true;
            self.weather = TflWeather::new(map, r, &mut self.sprites, observer, random);
        }
        if let Some(w) = self.weather.as_mut() {
            w.follow(r, observer, random);
            w.fraction = fraction;
        }
        let region = &self
            .view_region_cache
            .resolve(
                camera,
                self.view_size,
                (0, 0),
                self.cells,
                self.ground_version,
                &self.cell_flags,
            )
            .region;
        let cols = self.cells.0 as i32;
        let wind = self
            .weather
            .as_ref()
            .and_then(|w| w.wind.as_ref())
            .map(crate::particles::LocalWind::velocity);
        let bolts = &mut self.bolts;
        let sprites = &mut self.sprites;
        let cell_flags = &self.cell_flags;
        let mut lightning = |random: &mut LocalRandom| {
            if let Some(sim) = r.sim() {
                bolts.follow(
                    map,
                    sim,
                    r.tick(),
                    region,
                    cell_flags,
                    cols,
                    sprites,
                    random,
                );
            }
        };
        if let Some(l) = self.local.as_mut() {
            let [ex, ey, ez] = camera.eye_position();
            let (_, _, forward) = camera.view_axes();
            let frame = world_frame(self.cells);
            let in_front = |w: [i32; 3]| {
                let p = frame.from_engine(w.map(|c| c as f32));
                let d = [p[0] - ex, p[1] - ey, p[2] - ez];
                d[0] * forward[0] + d[1] * forward[1] + d[2] * forward[2]
                    > 0x22 as f32 / WORLD_PER_RENDER_UNIT
            };
            l.follow(
                r,
                region,
                cell_flags,
                cols,
                eye,
                &in_front,
                wind,
                &mut lightning,
            );
            l.update_surfaces(r, cell_flags, cols, fraction);
        } else {
            match self.ground.as_mut() {
                Some(g) => lightning(&mut g.stains.random),
                None => lightning(&mut self.bolts_random),
            }
        }
    }

    pub(super) fn grow_atlas(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.sprites.take_grown(&mut self.atlas_images) {
            info!(
                "TFL: {} bitmaps; the atlas is made again",
                self.atlas_images
            );
            self.atlas = grow_atlas_from_images_with_offsets(
                device,
                queue,
                &self.billboard_renderer.texture_bind_group_layout,
                &self.atlas,
                &self.sprites.out.images,
                &self.sprites.out.offsets,
            );
            if let Some(w) = self.weather.as_mut() {
                w.sprites = None;
            }
            if let Some(l) = self.local.as_mut() {
                l.sprites = None;
            }
            self.bolts.sprites = None;
        }
        if let Some(w) = self.weather.as_mut().filter(|w| w.sprites.is_none()) {
            w.make_sprites(&self.atlas);
        }
        if let Some(l) = self.local.as_mut().filter(|l| l.sprites.is_none()) {
            l.make_sprites(&self.atlas);
        }
        if self.bolts.wants_sprites() {
            self.bolts.make_sprites(&self.atlas);
        }
    }

    pub(super) fn lists(&mut self, camera: &Camera, size: (u32, u32)) -> WorldLists {
        let mut lists = WorldLists {
            objects: Vec::with_capacity(self.drawn.len()),
            ..Default::default()
        };
        for &(b, reflection, rule) in &self.drawn {
            rule.billboards(RULES, b, reflection, &mut lists.objects);
        }
        self.view_size = size;
        self.render_size = size;
        lists.lightning = self.bolts.billboards(
            camera,
            size,
            &self.atlas,
            world_frame(self.cells),
            self.reflection_tint,
        );
        if let Some(l) = self.local.as_ref() {
            lists.local_projectiles = l.billboards(
                camera,
                &self.atlas,
                world_frame(self.cells),
                self.reflection_tint,
            );
        }
        if self.weather.is_some() {
            let entry = self.view_region_cache.resolve(
                camera,
                size,
                (0, 0),
                self.cells,
                self.ground_version,
                &self.cell_flags,
            );
            if let Some(w) = self.weather.as_ref() {
                lists.particles =
                    w.billboards_in(camera, &entry.view, &entry.region, self.cells, &self.atlas);
            }
        }
        if let Some(colors) = self.interface_colors.as_ref() {
            for f in &self.framed {
                lists.overlays.extend(tfl_selection_overlays(
                    f.position,
                    f.bounds,
                    f.flipped,
                    f.monster,
                    TflFrameStyle {
                        hovered_only: f.hovered_only,
                        frame: f.frame,
                        thick: self.look.view.tfl_selection_boxes,
                        submerged: f.submerged,
                    },
                    colors,
                    camera,
                    size,
                ));
            }
            if let Some(band) = self.markers.band {
                lists
                    .overlays
                    .extend(band_rectangle_overlays(band, colors, size));
            }
            if let Some(f) = self.markers.gesture.as_ref() {
                lists.overlays.extend(facing_arrows_at(
                    &f.gesture,
                    f.units.iter().copied(),
                    colors,
                ));
            }
        }
        lists
    }
}

pub(super) fn headless_tfl_controls(args: &Args) -> crate::controls::Controls {
    crate::conf::load_table(
        crate::conf::to_read(args.conf.as_deref(), true),
        &["tfl", "controls"],
        crate::controls::tfl::tfl_defaults,
        crate::controls::Controls::tfl_with_override,
    )
    .0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_enhancement_pack(dir: &std::path::Path, file_name: &str) {
        let mut header = [0u8; mandrake_tag::header::SBMonoHeader::SIZE];
        header[0..2].copy_from_slice(&6i16.to_be_bytes());
        std::fs::write(dir.join(file_name), header).unwrap();
    }

    #[test]
    fn tfl_enhancement_packs_respect_explicit_list_and_auto_discover() {
        let root =
            std::env::temp_dir().join(format!("mandrake-tfl-enh-packs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tags = root.join("tags");
        let plugins = root.join("plugins");
        std::fs::create_dir_all(&tags).unwrap();
        std::fs::create_dir_all(&plugins).unwrap();
        let archive = tags.join("international large install");
        write_enhancement_pack(&plugins, "Alpha Pack");
        write_enhancement_pack(&plugins, "Beta Pack");

        let auto = resolve_tfl_enhancement_packs(&archive, &[], &[]);
        let auto_names: Vec<&str> = auto.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(auto_names, vec!["Alpha Pack", "Beta Pack"]);

        let explicit = resolve_tfl_enhancement_packs(&archive, &[], &["Beta Pack".to_owned()]);
        let explicit_names: Vec<&str> = explicit.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(explicit_names, vec!["Beta Pack"]);

        let missing = resolve_tfl_enhancement_packs(&archive, &[], &["No Such Pack".to_owned()]);
        assert!(missing.is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tfl_fire_enhanced_emits_warning_only_when_enabled() {
        assert!(tfl_fire_enhanced_warning(crate::args::Fire::Off).is_none());
        let msg = tfl_fire_enhanced_warning(crate::args::Fire::Enhanced)
            .expect("expected warning for --fire enhanced in TFL");
        assert!(msg.contains("--fire enhanced"));
    }

    fn flat_tfl_cells(cols: u32, rows: u32) -> Vec<mandrake_tag::tfl::TflCell> {
        vec![
            mandrake_tag::tfl::TflCell {
                physical_height: 0,
                word_2: 0,
                flags: 0,
                byte_5: 0,
                first_object_index: -1,
            };
            (cols * rows) as usize
        ]
    }

    #[test]
    fn tfl_view_region_cache_hits_and_invalidates_on_camera_size_and_ground() {
        let cells = (64, 64);
        let ground = flat_tfl_cells(cells.0, cells.1);
        let mut camera = Camera {
            target: [0.0, 0.0, 0.0],
            distance: 16.0,
            pitch: 0.6,
            ..Default::default()
        };

        let mut cache = TflViewRegionCache::default();
        let v1 = cache
            .resolve(&camera, (1024, 768), (0, 0), cells, 0, &ground)
            .version;
        assert_eq!(cache.builds, 1);

        let v2 = cache
            .resolve(&camera, (1024, 768), (0, 0), cells, 0, &ground)
            .version;
        assert_eq!(v1, v2);
        assert_eq!(cache.builds, 1);
        assert!(cache.get(&camera, (1024, 768), (0, 0), cells, 0).is_some());

        let v_other_size = cache
            .resolve(&camera, (1280, 720), (0, 0), cells, 0, &ground)
            .version;
        assert_ne!(v_other_size, v1);
        assert_eq!(cache.builds, 2);

        let v_back = cache
            .resolve(&camera, (1024, 768), (0, 0), cells, 0, &ground)
            .version;
        assert_eq!(v_back, v1);
        assert_eq!(cache.builds, 2);

        let v_ground = cache
            .resolve(&camera, (1024, 768), (0, 0), cells, 1, &ground)
            .version;
        assert_ne!(v_ground, v1);
        assert_eq!(cache.builds, 3);

        camera.yaw += 0.25;
        let v_yaw = cache
            .resolve(&camera, (1024, 768), (0, 0), cells, 1, &ground)
            .version;
        assert_ne!(v_yaw, v_ground);
        assert_eq!(cache.builds, 4);
    }

    #[test]
    fn tfl_view_culling_respects_bounds_reflections_and_velocity_aligned() {
        let cells = (128, 128);
        let ground = flat_tfl_cells(cells.0, cells.1);
        let camera = Camera {
            target: [0.0, 0.0, 0.0],
            distance: 14.0,
            pitch: 0.55,
            yaw: 0.0,
            ..Default::default()
        };
        let (view, region) = tfl_region_parts(&camera, (1024, 768), (0, 0), cells, &ground);
        let frustum = TflViewFrustum::from_region_view(&view);

        let make_obj = |world: [i32; 3]| {
            crate::tfl_objects::drawn_object(
                0,
                world,
                cells,
                (0, 0, 0),
                (mandrake_common::FourCC(*b"test"), 0),
                (0, false, 0x100),
                None,
            )
        };
        let bounds = Some(crate::tfl_objects::SequenceCullBounds {
            velocity_aligned: false,
            max_radius_world: 256.0,
        });

        let center = make_obj([64 * 1024, 64 * 1024, 0]);
        assert!(object_in_view(
            &region, &frustum, &center, false, bounds, 0.0
        ));

        let far_offscreen = make_obj([2 * 1024, 2 * 1024, 0]);
        assert!(!object_in_view(
            &region,
            &frustum,
            &far_offscreen,
            false,
            bounds,
            0.0
        ));

        let vel_bounds = Some(crate::tfl_objects::SequenceCullBounds {
            velocity_aligned: true,
            max_radius_world: 256.0,
        });
        assert!(object_in_view(
            &region,
            &frustum,
            &far_offscreen,
            false,
            vel_bounds,
            0.0
        ));

        let huge_bounds = Some(crate::tfl_objects::SequenceCullBounds {
            velocity_aligned: false,
            max_radius_world: 200_000.0,
        });
        assert!(object_in_view(
            &region,
            &frustum,
            &far_offscreen,
            false,
            huge_bounds,
            0.0
        ));
    }

    #[test]
    fn tfl_shadow_cache_reuses_slots_shares_shapes_and_invalidates_on_detail() {
        let mut cache = TflShadowCache::default();
        cache.begin_detail(true);

        let shape = TflShadowShapeKey {
            collection: mandrake_common::FourCC(*b"mufs"),
            sequence: 1,
            frame: 0,
            view: 0,
            facing: 0,
            scale: 0x100,
            flags: 0,
        };
        let key_a = TflShadowKey {
            shape,
            world: [10_000, 10_000, 0],
            above_ground: 0,
            in_water_top: None,
            transfer: (0, 0, 0),
        };
        let key_b = TflShadowKey {
            world: [20_000, 30_000, 0],
            ..key_a
        };
        let sprite = || {
            Some(crate::unit_anim::ShadowSprite {
                width: 2,
                height: 2,
                offset_x: 0,
                offset_y: 0,
                flags: 0,
                pixels: vec![0x80; 4].into(),
            })
        };

        let (s1, changed1) = cache.resolve_static(0, key_a, sprite);
        assert!(s1.is_some());
        assert!(changed1);
        assert_eq!(cache.shape_computes, 1);

        let (s1_again, changed1_again) = cache.resolve_static(0, key_a, || panic!("should hit"));
        assert_eq!(s1_again, s1);
        assert!(!changed1_again);
        assert_eq!(cache.shape_computes, 1);

        let (s2, changed2) = cache.resolve_static(1, key_b, || panic!("should share shape"));
        assert!(s2.is_some());
        assert!(changed2);
        assert_eq!(cache.shape_computes, 1);

        let (d1, d_changed1) = cache.resolve_dynamic(0, key_a, || panic!("should share shape"));
        assert!(d1.is_some());
        assert!(d_changed1);
        let (d2, d_changed2) = cache.resolve_dynamic(0, key_b, || panic!("should share shape"));
        assert!(d2.is_some());
        assert!(d_changed2);
        assert_eq!(cache.shape_computes, 1);

        cache.begin_detail(false);
        let (s3, changed3) = cache.resolve_static(0, key_a, sprite);
        assert!(s3.is_some());
        assert!(changed3);
        assert_eq!(cache.shape_computes, 2);
    }

    #[test]
    fn tfl_view_outline_cache_reuses_until_camera_or_ground_changes() {
        let cells = (64, 64);
        let ground = flat_tfl_cells(cells.0, cells.1);
        let mut camera = Camera {
            target: [0.0, 0.0, 0.0],
            distance: 16.0,
            pitch: 0.6,
            ..Default::default()
        };
        let mut cache = TflViewRegionCache::default();
        let expected = crate::tfl_minimap::view_outline(&camera, (1024, 768), cells, &ground);
        let o1 = cache
            .resolve_outline(&camera, (1024, 768), (0, 0), cells, 0, &ground)
            .clone();
        assert_eq!(o1, expected);
        assert_eq!(cache.builds, 1);

        let o2 = cache
            .resolve_outline(&camera, (1024, 768), (0, 0), cells, 0, &ground)
            .clone();
        assert_eq!(o2, expected);
        assert_eq!(cache.builds, 1);

        camera.yaw += 0.35;
        let expected_moved = crate::tfl_minimap::view_outline(&camera, (1024, 768), cells, &ground);
        let o3 = cache
            .resolve_outline(&camera, (1024, 768), (0, 0), cells, 0, &ground)
            .clone();
        assert_eq!(o3, expected_moved);
        assert_eq!(cache.builds, 2);
    }

    #[test]
    fn tfl_deferred_tiles_matches_flipped_x_and_flushes_on_pan() {
        let (cell_w, cell_h) = (128u32, 128u32);
        let (tex_w, tex_h) = (1024u32, 1024u32);
        let mut cells = flat_tfl_cells(cell_w, cell_h);
        for r in 0..cell_h {
            for c in 0..cell_w {
                let idx = (r * cell_w + c) as usize;
                if c < 24 {
                    cells[idx].physical_height = 2048;
                } else if c > 96 {
                    cells[idx].physical_height = -1024;
                    cells[idx].flags = crate::tfl_landscape::CELL_WATER;
                }
            }
        }
        let mut tiles = tfl_deferred_tiles(&cells, (cell_w, cell_h), tex_w, tex_h);
        let half_w = cell_w as f32 * TFL_CELL_SIZE * 0.5;
        let half_d = cell_h as f32 * TFL_CELL_SIZE * 0.5;

        for (tx, ty) in [(0u32, 0u32), (15, 0), (0, 15), (15, 15), (4, 9)] {
            let aabb = tiles.aabb_of(tx, ty);
            assert!(aabb[0] < aabb[1] && aabb[2] < aabb[3] && aabb[4] < aabb[5]);
            let px0 = tx * 64;
            let px1 = (px0 + 64).min(tex_w);
            let py0 = ty * 64;
            let py1 = (py0 + 64).min(tex_h);
            for (px, py) in [(px0, py0), (px1, py0), (px0, py1), (px1, py1)] {
                let col = px as f32 * (cell_w as f32 / tex_w as f32);
                let row = py as f32 * (cell_h as f32 / tex_h as f32);
                let rx = half_w - col * TFL_CELL_SIZE;
                let rz = row * TFL_CELL_SIZE - half_d;
                assert!(rx >= aabb[0] && rx <= aabb[1]);
                assert!(rz >= aabb[4] && rz <= aabb[5]);
            }
        }

        let low_px = mandrake_view::landscape::PixelRect {
            x: 64,
            y: 512,
            width: 16,
            height: 16,
        };
        let high_px = mandrake_view::landscape::PixelRect {
            x: 928,
            y: 512,
            width: 16,
            height: 16,
        };
        let size = (1280, 720);
        let mut camera = Camera::new([112.0, 4.0, 0.0], 20.0, 0.0, 0.7);
        let mut dirty = vec![low_px, high_px];
        tiles.filter_dirty(&mut dirty, &camera, size);
        assert_eq!(dirty, vec![low_px]);
        assert!(tiles.has_deferred());

        camera.target = [-104.0, 0.0, 0.0];
        let mut flushed = Vec::new();
        tiles.filter_dirty(&mut flushed, &camera, size);
        assert_eq!(flushed, vec![high_px]);
        assert!(!tiles.has_deferred());

        tiles.expand_cell_y(8, 64, cell_w, cell_h, 20.0);
        assert!(tiles.aabb_of(1, 8)[3] >= 24.0);
    }

    #[test]
    fn tfl_ground_static_dynamic_and_stain_upload_matches_whole_reference() {
        let (tex_w, tex_h) = (512u32, 512u32);
        let (cell_w, cell_h) = (64u32, 64u32);
        let mut palette16 = [[0u16; 3]; 256];
        for (i, c) in palette16.iter_mut().enumerate() {
            let v = (i as u16) << 8;
            *c = [v, v.wrapping_mul(3), v.wrapping_mul(5)];
        }
        let mut color_index = vec![0u8; (tex_w * tex_h) as usize];
        let mut shadow_map = vec![0u8; (tex_w * tex_h) as usize];
        for y in 0..tex_h {
            for x in 0..tex_w {
                let i = (y * tex_w + x) as usize;
                color_index[i] = ((x + y) % 64) as u8;
                shadow_map[i] = 128 + ((x ^ y) % 96) as u8;
            }
        }
        let blood_remap: Box<[u8; 256]> =
            Box::new(std::array::from_fn(|i| (i as u8).wrapping_add(17) % 64));
        let tex = mandrake_tag::collection::TerrainTexture {
            width: tex_w,
            height: tex_h,
            color_index,
            shadow_map,
            palette16,
            color_count: 64,
            blood_remap: Some(blood_remap),
        };

        let mut texels = tfl_landscape_texels(&tex);
        texels.prepare_stains();
        let mut framebuffer = texels.rgba_tracking(&[]);

        let make_shadow = |wx: i32, wy: i32, val: u8, mode_lighten: bool| {
            let sprite = crate::unit_anim::ShadowSprite {
                width: 8,
                height: 8,
                offset_x: 4,
                offset_y: 4,
                flags: u32::from(mode_lighten),
                pixels: vec![val; 64].into(),
            };
            ObjectShadow::at((wx, wy), 0x8000, &sprite)
        };

        let static_shadows = vec![
            make_shadow(32 * 64, 256 * 64, 160, false),
            make_shadow(460 * 64, 256 * 64, 140, false),
        ];
        let mut dynamic_shadows = vec![
            make_shadow(34 * 64, 256 * 64, 120, false),
            make_shadow(36 * 64, 258 * 64, 90, true),
        ];

        let mut static_grid = crate::myth2_rig::StaticShadowGridCache::default();
        let mut diff_scratch = mandrake_view::landscape::OverlayDiffScratch::default();
        let mut upload = crate::myth2_rig::LandscapeUpload::default();
        let cells = flat_tfl_cells(cell_w, cell_h);
        let mut deferred = tfl_deferred_tiles(&cells, (cell_w, cell_h), tex_w, tex_h);

        let mut dirty = Vec::new();
        let new_s: Vec<ShadeOverlay<'_>> =
            static_shadows.iter().map(ObjectShadow::overlay).collect();
        let new_d: Vec<ShadeOverlay<'_>> =
            dynamic_shadows.iter().map(ObjectShadow::overlay).collect();
        mandrake_view::landscape::changed_overlay_rects_into(
            &[],
            &new_s,
            tex_w,
            tex_h,
            &mut diff_scratch,
            &mut dirty,
        );
        mandrake_view::landscape::changed_overlay_rects_into(
            &[],
            &new_d,
            tex_w,
            tex_h,
            &mut diff_scratch,
            &mut dirty,
        );
        static_grid.ensure(&static_shadows, tex_w, tex_h, true);
        upload.clear();
        texels.rebuild_regions_with_static(
            &mut dirty,
            &static_grid.grid,
            |i| static_shadows[i].overlay(),
            &new_d,
            |rect, write_rgba| upload.add_with(rect, |dst, padded| write_rgba(dst, padded)),
        );
        upload.apply_to_rgba(&mut framebuffer, tex_w);

        let old_dynamic = dynamic_shadows.clone();
        dynamic_shadows[0] = make_shadow(38 * 64, 254 * 64, 120, false);
        dirty.clear();
        let old_d: Vec<ShadeOverlay<'_>> = old_dynamic.iter().map(ObjectShadow::overlay).collect();
        let cur_d: Vec<ShadeOverlay<'_>> =
            dynamic_shadows.iter().map(ObjectShadow::overlay).collect();
        mandrake_view::landscape::changed_overlay_rects_into(
            &old_d,
            &cur_d,
            tex_w,
            tex_h,
            &mut diff_scratch,
            &mut dirty,
        );
        let mut rng = 0x1234u16;
        let mut next_rng = || {
            rng = rng.wrapping_mul(25173).wrapping_add(13849);
            rng
        };
        if let Some(r) = texels.bloody_mesh((464 * 64, 256 * 64), &|_, _| false, &mut next_rng) {
            dirty.push(r);
        }
        if let Some(r) =
            texels.footstep_above((33 * 64, 256 * 64), TFL_FOOTPRINT_SHADE, &mut next_rng)
        {
            dirty.push(r);
        }
        let stain = mandrake_view::landscape::StainBitmap {
            width: 4,
            height: 4,
            key_x: 2,
            key_y: 2,
            color: vec![5; 16],
            mask: vec![128; 16],
        };
        let remap: [u8; 256] = std::array::from_fn(|i| (i % 64) as u8);
        if let Some(r) = texels.apply_stain_remapped(
            &stain,
            &remap,
            (462 * 64, 258 * 64),
            (false, true),
            &|_, _| false,
        ) {
            dirty.push(r);
        }

        let mut camera = Camera::new([56.0, 0.0, 0.0], 14.0, 0.0, 0.8);
        deferred.filter_dirty(&mut dirty, &camera, (1280, 720));
        assert!(deferred.has_deferred());
        upload.clear();
        texels.rebuild_regions_with_static(
            &mut dirty,
            &static_grid.grid,
            |i| static_shadows[i].overlay(),
            &cur_d,
            |rect, write_rgba| upload.add_with(rect, |dst, padded| write_rgba(dst, padded)),
        );
        upload.apply_to_rgba(&mut framebuffer, tex_w);

        camera.target = [-52.0, 0.0, 0.0];
        dirty.clear();
        deferred.filter_dirty(&mut dirty, &camera, (1280, 720));
        assert!(!deferred.has_deferred());
        upload.clear();
        texels.rebuild_regions_with_static(
            &mut dirty,
            &static_grid.grid,
            |i| static_shadows[i].overlay(),
            &cur_d,
            |rect, write_rgba| upload.add_with(rect, |dst, padded| write_rgba(dst, padded)),
        );
        upload.apply_to_rgba(&mut framebuffer, tex_w);

        let all_overlays: Vec<ShadeOverlay<'_>> = static_shadows
            .iter()
            .chain(&dynamic_shadows)
            .map(ObjectShadow::overlay)
            .collect();
        let reference = texels.rgba(&all_overlays);
        assert_eq!(framebuffer, reference);
    }
}
