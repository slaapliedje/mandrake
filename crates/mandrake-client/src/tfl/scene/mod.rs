mod cache;
mod cull;
mod ground;
mod look;
mod passes;
#[cfg(test)]
mod tests;
mod weather;

use mandrake_common::LocalRandom;
use mandrake_render::{
    BillboardRenderer, ModelRenderer, RenderPipelineConfig, TerrainMesh, TerrainRenderer,
    TranslucentBatch, create_atlas_from_images_with_offsets,
};
use mandrake_tag::InterfaceColorTable;
use mandrake_view::selection::{ObjectBounds, PixelRect};
use mandrake_view::{billboard::BillboardInstance, camera::Camera};
use tracing::info;

use crate::args::Args;
use crate::object_history::FRACTION_ONE;
use crate::object_sprites::DrawnObject;
use crate::overlays::TflMonsterOverlay;
use crate::tfl_game::{FrameTime, TflReplay};
use crate::tfl_hud::TflHudView;
use crate::tfl_lightning::TflBolts;
use crate::tfl_local_projectiles::TflLocal;
use crate::tfl_map::TflMap;
use crate::tfl_models::TflModels;
use crate::tfl_objects::{TFL_CELL_SIZE, TflSprites, WORLD_PER_RENDER_UNIT, tfl_sprites};
use crate::world_assembly::ObjectRule;
use crate::world_view::ClientRules;

use cache::{TflPrepareScratch, TflSceneCaches};
use ground::{TflGround, tfl_deferred_tiles};
use weather::TflWeather;

pub(crate) use cull::tfl_region;
#[cfg(all(test, feature = "slow-tests"))]
pub(super) use ground::TFL_FOOTPRINT_SHADE;
pub(crate) use ground::{TflStains, tag_blend_table, tfl_landscape_texels};
pub(crate) use look::TflLook;

pub(super) const LOCAL_TEAM: i16 = 0;
pub(super) const FIRST_VIEW_SIZE: (u32, u32) = (1024, 768);
pub(super) const OBJECT_FLIPPED: u32 = 0x4_0000;
pub(super) const RULES: &ClientRules = &ClientRules::TFL;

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

fn shared_random<'a>(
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

pub(crate) fn world_frame((cols, rows): (u32, u32)) -> mandrake_view::model_surfaces::WorldFrame {
    mandrake_view::model_surfaces::WorldFrame {
        half_width: cols as f32 * TFL_CELL_SIZE * 0.5,
        half_height: rows as f32 * TFL_CELL_SIZE * 0.5,
    }
}

pub(super) fn observer_view(camera: &Camera, cells: (u32, u32)) -> TflHudView {
    let o = mandrake_view::camera::ObserverController::from_camera(camera);
    TflHudView::of_observer(o.origin, o.yaw, (cells.0 as i32, cells.1 as i32))
}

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

pub(super) struct PreparedSunBounds {
    pub(super) camera: Camera,
    pub(super) size: (u32, u32),
    pub(super) sun: Option<crate::lighting::DirectionalSun>,
    pub(super) bounds: mandrake_render::SunShadowBounds,
}

pub(crate) struct TflScene {
    terrain_renderer: TerrainRenderer,
    model_renderer: ModelRenderer,
    billboard_renderer: BillboardRenderer,
    terrain_mesh: TerrainMesh,
    waves: Option<crate::tfl_landscape::TflWaves>,
    ground: Option<TflGround>,
    models: TflModels,
    pub(super) sprites: TflSprites,
    pub(super) atlas: mandrake_render::TextureAtlas,
    atlas_images: usize,
    pub(super) drawn: Vec<(BillboardInstance, Option<BillboardInstance>, ObjectRule)>,
    pub(super) sun_shadow_casters: Vec<BillboardInstance>,
    pub(super) prepared_sun_bounds: Option<PreparedSunBounds>,
    pub(super) cell_flags: Vec<mandrake_tag::tfl::TflCell>,
    pub(super) ground_tick: Option<u32>,
    translucent_batch: TranslucentBatch,
    first_pass_batch: TranslucentBatch,
    pub(super) prepared: Option<(u64, Camera, i32)>,
    pub(super) cells: (u32, u32),
    model_reflections: mandrake_render::ReflectionBatch,
    pub(super) reflection_tint: [u8; 8],
    pub(super) ground_glow: bool,
    pub(super) glow: Vec<crate::scenery_billboards::ObjectShadow>,
    lights: Vec<mandrake_render::PointLight>,
    fires: Option<crate::lighting::tfl::TflFires>,
    ripple: Option<crate::tfl_landscape::Waves>,
    interface_colors: Option<InterfaceColorTable>,
    markers: TflMarkers,
    framed: Vec<Framed>,
    pub(super) weather: Option<TflWeather>,
    weather_tried: bool,
    look: TflLook,
    reflection_edge: Option<((u32, u32), mandrake_render::ReflectionEdge)>,
    gtao: Option<mandrake_render::GtaoPass>,
    point_shadow_atlas: mandrake_render::PointLightShadowAtlas,
    sun_shadow_map: mandrake_render::SunShadowMap,
    detail_applied: bool,
    applied_detail: Option<usize>,
    water_pipelines: std::sync::OnceLock<mandrake_render::water::SharedWaterPipelines>,
    water: Option<crate::tfl_water::TflWater>,
    water_followed: bool,
    water_time: FrameTime,
    water_clock_override: Option<(f64, f32, bool)>,
    pub(super) local: Option<TflLocal>,
    local_tried: bool,
    fixed_frames: bool,
    glide: bool,
    bolts: TflBolts,
    pub(super) bolts_random: LocalRandom,
    pub(super) view_size: (u32, u32),
    render_size: (u32, u32),
    caches: TflSceneCaches,
    scratch: TflPrepareScratch,
    pub(crate) streamer: crate::asset_stream::AssetStreamer,
    pending_detail: Option<TflPendingDetail>,
}

struct TflPendingDetail {
    batch_id: u64,
    detail: std::sync::Arc<mandrake_render::detail::LandscapeDetail>,
    textures: mandrake_render::detail::DetailTextures,
    remaining_layers: usize,
}

impl TflScene {
    pub(crate) fn model_pick(&self) -> &crate::tfl_models::ModelPick {
        self.models.pick()
    }

    pub(crate) fn set_shared_water_pipelines(
        &self,
        shared: mandrake_render::water::SharedWaterPipelines,
    ) {
        let _ = self.water_pipelines.set(shared);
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
        let point_shadow_atlas = mandrake_render::PointLightShadowAtlas::new_lazy(None);
        let sun_shadow_map =
            mandrake_render::SunShadowMap::new_lazy(Some(point_shadow_atlas.shared_pipelines()));
        let model_renderer = ModelRenderer::new(device, queue, config);
        let billboard_renderer =
            BillboardRenderer::with_interface_format(device, queue, config, interface_format);
        let cells = replay
            .and_then(TflReplay::cells)
            .unwrap_or(&map.tfl_mesh.cells);
        let terrain_mesh = crate::tfl_landscape::tfl_terrain_mesh(device, map, cells, None);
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
                baked_shadow_scale_256: crate::scenery_billboards::DEFAULT_BAKED_SHADOW_SCALE_256,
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
            sun_shadow_casters: Vec::new(),
            prepared_sun_bounds: None,
            cell_flags: cells.to_vec(),
            ground_tick: replay.map(TflReplay::tick),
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
            gtao: None,
            point_shadow_atlas,
            sun_shadow_map,
            detail_applied: false,
            applied_detail: None,
            water_pipelines: std::sync::OnceLock::new(),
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
            caches: TflSceneCaches::default(),
            scratch: TflPrepareScratch::default(),
            streamer: crate::asset_stream::AssetStreamer::new(
                false,
                crate::args::DEFAULT_STREAM_BUDGET_MB,
            ),
            pending_detail: None,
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

    pub(super) fn reset_for_jump(&mut self, map: &TflMap, rewound: bool) {
        if let Some(g) = self.ground.as_mut() {
            g.reset_for_jump(map, rewound);
        }
        self.caches.invalidate_for_jump(rewound);
        self.look.ambient_pulse.clear();
        self.lights.clear();
        self.glow.clear();
        self.local = None;
        self.local_tried = false;
        self.bolts = TflBolts::new();
        self.prepared = None;
        self.prepared_sun_bounds = None;
        self.ground_tick = None;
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
        self.streamer.set_enabled(look.view.async_streaming);
        self.streamer.set_budget_mb(look.view.stream_budget_mb);
        let hd_changed = self.look.view.hd_sprites != look.view.hd_sprites
            || self.look.hd_sprite_packs.len() != look.hd_sprite_packs.len()
            || !self
                .look
                .hd_sprite_packs
                .iter()
                .zip(&look.hd_sprite_packs)
                .all(|(a, b)| std::sync::Arc::ptr_eq(a, b));
        if hd_changed {
            self.models
                .set_hd_sprites(look.view.hd_sprites, &look.hd_sprite_packs);
        }
        self.look = look;
        self.prepared = None;
        self.detail_applied = false;
        self.water_followed = false;
    }

    pub(crate) fn enqueue_deferred_detail(&mut self, device: &wgpu::Device, map: &TflMap) {
        if self.look.detail.is_some()
            || !self.look.view.detail_textures
            || !self.look.view.async_streaming
        {
            return;
        }
        let packs = std::mem::take(&mut self.look.deferred_detail_packs);
        let limits = device.limits();
        let batch_id = self.streamer.next_batch_id();
        if let Some(job) = crate::map_load::prepare_landscape_detail_job(
            batch_id,
            mandrake_render::upload_budget::UploadPriority::High,
            &packs,
            &map.archive,
            None,
            &map.mesh,
            (
                limits.max_texture_dimension_2d,
                limits.max_texture_array_layers,
            ),
        ) {
            self.streamer.submit(
                mandrake_render::upload_budget::UploadPriority::High,
                crate::asset_stream::StreamDecodeJob::LandscapeDetail(Box::new(job)),
            );
        }
    }

    pub(super) fn pump_streaming(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.streamer.is_idle() {
            return;
        }
        let blocking = !self.streamer.is_enabled();
        self.run_streaming_step(device, queue, blocking);
    }

    #[allow(dead_code)]
    pub(crate) fn drain_streaming_sync(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.streamer.is_idle() {
            return;
        }
        self.run_streaming_step(device, queue, true);
    }

    fn run_streaming_step(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, blocking: bool) {
        use crate::asset_stream::{StreamUploadOutcome, StreamUploadPayload};

        let mut finished: Option<(
            mandrake_render::detail::DetailTextures,
            std::sync::Arc<mandrake_render::detail::LandscapeDetail>,
        )> = None;

        let streamer = &mut self.streamer;
        let terrain_renderer = &mut self.terrain_renderer;
        let pending_detail = &mut self.pending_detail;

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
                        finished = Some((textures, start.detail));
                        *pending_detail = None;
                    } else {
                        *pending_detail = Some(TflPendingDetail {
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
                        finished = Some((done.textures, done.detail));
                    }
                    StreamUploadOutcome::detail_layer(uploaded)
                }
                _ => StreamUploadOutcome::NONE,
            }
        };

        if blocking || !streamer.is_enabled() {
            streamer.drain_all_blocking(&mut handle_payload);
        } else {
            streamer.pump_uploads(&mut handle_payload);
        }

        if let Some((textures, detail)) = finished {
            self.terrain_renderer.attach_detail_textures(Some(textures));
            self.look.detail = Some(detail);
            self.detail_applied = true;
        }
    }

    pub(crate) fn look(&self) -> &TflLook {
        &self.look
    }

    pub(crate) fn look_mut(&mut self) -> &mut TflLook {
        &mut self.look
    }

    pub(crate) fn night_brightness(&self) -> Option<i16> {
        self.look.night_brightness()
    }

    pub(crate) fn set_night_brightness(&mut self, pct: i16) -> bool {
        let lit = self.look.set_night_brightness(pct);
        if lit {
            self.prepared = None;
        }
        lit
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

    #[cfg(all(test, feature = "slow-tests"))]
    pub(crate) fn has_water(&self) -> bool {
        self.water.is_some()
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
        self.caches
            .live
            .matches(replay)
            .then(|| self.caches.live.live_history())
    }

    pub(crate) fn cached_live_pick_view(
        &mut self,
        replay: &TflReplay,
        fraction: i32,
    ) -> crate::world_view::WorldView {
        self.caches.live.ensure(replay);
        self.caches.live.pick_view(replay, fraction)
    }

    pub(crate) fn view_outline(
        &self,
        camera: &Camera,
        size: (u32, u32),
    ) -> crate::minimap::OutlineView {
        if let Some(entry) = self.caches.view_region.get(
            camera,
            size,
            (0, 0),
            self.cells,
            self.caches.ground_version,
        ) {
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
        self.caches.ground_version
    }

    pub(crate) fn view_outline_cached(
        &mut self,
        camera: &Camera,
        size: (u32, u32),
    ) -> &crate::minimap::OutlineView {
        self.caches.view_region.resolve_outline(
            camera,
            size,
            (0, 0),
            self.cells,
            self.caches.ground_version,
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
