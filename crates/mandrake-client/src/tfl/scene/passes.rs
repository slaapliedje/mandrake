use mandrake_common::LocalRandom;
use mandrake_render::{RenderPipelineConfig, grow_atlas_from_images_with_offsets};
use mandrake_view::billboard::BillboardInstance;
use mandrake_view::camera::Camera;
use mandrake_view::projectile::EngineViewRows;
use tracing::info;

use crate::object_history::FRACTION_ONE;
use crate::object_sprites::{DrawnObject, ObjectDraw, ObjectFrame, SurfaceReflection, object_draw};
use crate::overlays::{
    TflFrameStyle, band_rectangle_overlays, facing_arrows_at, tfl_selection_overlays,
};
use crate::render_passes::{PassSkips, SpriteAtlases, WorldPasses, WorldTargets};
use crate::scenery_billboards::ObjectShadow;
use crate::tfl_game::{FrameTime, TflReplay};
use crate::tfl_local_projectiles::TflLocal;
use crate::tfl_map::TflMap;
use crate::tfl_objects::{TflObjectSprites, TflSprites, WORLD_PER_RENDER_UNIT};
use crate::world_assembly::{ObjectRule, WorldFeed, WorldFrame, WorldGpu, WorldLists, WorldModels};

use super::cache::{
    DynamicTickEntry, StaticTickObject, TflShadowCache, TflStaticCasterGrid, TflTickCacheKey,
};
use super::cull::{TflViewFrustum, object_in_view};
use super::ground::{OBJECT_NO_SHADOW, shadow_shape_of, tfl_ground_height_at};
use super::weather::TflWeather;
use super::{
    Framed, OBJECT_FLIPPED, RULES, TflScene, framed_of, glide, glide_allowed, in_water,
    observer_view, reflection_ripple, shared_random, world_frame,
};

pub(super) const TFL_DAYTIME_LOCAL_LIGHT_INTENSITY: f32 = 0.20;
const TFL_DAYTIME_DEDUP_RADIUS_SQ: f32 = 4.0 * 4.0;

pub(super) fn tfl_projectile_light(
    scale: crate::lighting::LightScaleMode,
    resolution: crate::lighting::ProjectileLightResolution,
    world_pos: [f32; 3],
    is_moving: bool,
    obj_idx: u32,
    time_seconds: f32,
) -> Option<mandrake_render::PointLight> {
    match resolution {
        crate::lighting::ProjectileLightResolution::Configured(Some(spec)) => {
            let base_intensity = scale.projectile_intensity(&spec);
            if base_intensity == 0.0 {
                return None;
            }
            let flick = if spec.flicker > 0.0 {
                let phase = crate::fire_fx::hash_f32(obj_idx) * core::f32::consts::TAU;
                crate::fire_fx::flicker_factor(time_seconds, phase, spec.flicker).max(0.25)
            } else {
                1.0
            };
            Some(mandrake_render::PointLight {
                pos: [
                    world_pos[0],
                    world_pos[1],
                    world_pos[2],
                    scale.radius(spec.radius),
                ],
                color: [
                    spec.color[0],
                    spec.color[1],
                    spec.color[2],
                    base_intensity * flick,
                ],
            })
        }
        crate::lighting::ProjectileLightResolution::Heuristic => match scale {
            crate::lighting::LightScaleMode::Night(_) => {
                let base = if is_moving { 1.85 } else { 1.0 };
                let intensity = scale.heuristic_intensity(base);
                (intensity > 0.0).then(|| crate::lighting::fire_light_at(world_pos, intensity))
            }
            crate::lighting::LightScaleMode::Daytime
            | crate::lighting::LightScaleMode::Blended { .. } => None,
        },
        crate::lighting::ProjectileLightResolution::Disabled
        | crate::lighting::ProjectileLightResolution::Configured(None) => None,
    }
}

pub(super) fn push_tfl_daytime_deduped(
    lights: &mut Vec<mandrake_render::PointLight>,
    candidate: mandrake_render::PointLight,
) {
    if let Some(existing) = lights.iter_mut().find(|other| {
        let dx = other.pos[0] - candidate.pos[0];
        let dy = other.pos[1] - candidate.pos[1];
        let dz = other.pos[2] - candidate.pos[2];
        dx * dx + dy * dy + dz * dz <= TFL_DAYTIME_DEDUP_RADIUS_SQ
            && other.color[3] * candidate.color[3] > 0.0
    }) {
        if candidate.color[3].abs() > existing.color[3].abs() {
            *existing = candidate;
        }
    } else {
        lights.push(candidate);
    }
}

pub(super) fn merge_tfl_daytime_lights(
    mut lightning: Vec<mandrake_render::PointLight>,
    fire_lights: &mut [mandrake_render::PointLight],
    local_lights: Vec<mandrake_render::PointLight>,
    focus: [f32; 3],
) -> Vec<mandrake_render::PointLight> {
    let dist_sq = |l: &mandrake_render::PointLight| {
        (l.pos[0] - focus[0]).powi(2)
            + (l.pos[1] - focus[1]).powi(2)
            + (l.pos[2] - focus[2]).powi(2)
    };
    lightning.sort_by(|a, b| {
        dist_sq(a)
            .partial_cmp(&dist_sq(b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    fire_lights.sort_by(|a, b| {
        dist_sq(a)
            .partial_cmp(&dist_sq(b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut out = Vec::with_capacity(crate::lighting::MAX_ACTIVE_LIGHTS);
    for light in lightning {
        if out.len() >= crate::lighting::MAX_ACTIVE_LIGHTS {
            return out;
        }
        out.push(light);
    }
    for &light in fire_lights.iter() {
        if out.len() >= crate::lighting::MAX_ACTIVE_LIGHTS {
            return out;
        }
        out.push(light);
    }
    let scale = crate::lighting::LightScaleMode::Daytime;
    for mut light in local_lights {
        if out.len() >= crate::lighting::MAX_ACTIVE_LIGHTS {
            break;
        }
        light.pos[3] = scale.radius(light.pos[3]);
        let overlapped = out.iter().any(|existing| {
            let dx = existing.pos[0] - light.pos[0];
            let dy = existing.pos[1] - light.pos[1];
            let dz = existing.pos[2] - light.pos[2];
            dx * dx + dy * dy + dz * dz <= TFL_DAYTIME_DEDUP_RADIUS_SQ
                && existing.color[3] * light.color[3] > 0.0
        });
        if !overlapped {
            out.push(light);
        }
    }
    out
}

fn merge_sorted_shadows(
    a: &[(i32, ObjectShadow)],
    b: &[(i32, ObjectShadow)],
    extra_capacity: usize,
) -> Vec<ObjectShadow> {
    let mut out = Vec::with_capacity(a.len() + b.len() + extra_capacity);
    let (mut ia, mut ib) = (0usize, 0usize);
    while ia < a.len() && ib < b.len() {
        if a[ia].0 <= b[ib].0 {
            out.push(a[ia].1.clone());
            ia += 1;
        } else {
            out.push(b[ib].1.clone());
            ib += 1;
        }
    }
    while ia < a.len() {
        out.push(a[ia].1.clone());
        ia += 1;
    }
    while ib < b.len() {
        out.push(b[ib].1.clone());
        ib += 1;
    }
    out
}

impl TflScene {
    pub(super) fn follow_detail(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &TflMap,
    ) {
        if !std::mem::replace(&mut self.detail_applied, true) {
            self.terrain_renderer
                .set_detail(device, queue, self.look.detail.as_deref());
        }
        let next_detail = self
            .look
            .detail
            .as_ref()
            .map(|d| std::sync::Arc::as_ptr(d) as usize);
        if self.applied_detail != next_detail {
            self.terrain_mesh = crate::tfl_landscape::tfl_terrain_mesh(
                device,
                map,
                &self.cell_flags,
                self.look.detail.as_deref(),
            );
            self.applied_detail = next_detail;
            if let Some(w) = self.waves.as_mut() {
                w.invalidate();
            }
            self.water_followed = false;
            self.prepared_sun_bounds = None;
        }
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
            let shared = self
                .water_pipelines
                .get_or_init(|| mandrake_render::water::SharedWaterPipelines::new(device));
            crate::tfl_water::TflWater::new(
                &crate::tfl_water::WaterGpu {
                    device,
                    queue,
                    terrain: &self.terrain_renderer,
                    billboards: &self.billboard_renderer,
                    shared: Some(shared),
                },
                map,
                &self.cell_flags,
                &self.terrain_mesh,
                settings,
                self.ground.as_ref().map(|g| &g.stains.texels),
                map.water_color_texture.as_ref(),
            )
        });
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

    fn poll_reloads_and_apply(&mut self, queue: &wgpu::Queue) {
        let reloaded = self.look.poll_reloads();
        if reloaded.any_changed {
            self.prepared = None;
            self.prepared_sun_bounds = None;
        }
        if let Some(dir) = reloaded.water_light_changed
            && let Some(water) = self.water.as_mut()
        {
            water.set_light_direction(queue, dir);
        }
        if self.look.water_settings_dirty {
            self.look.water_settings_dirty = false;
            if let (Some(water), Some(settings)) = (self.water.as_mut(), self.look.water.as_ref()) {
                let _ = water.update_settings(queue, settings);
            }
        }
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
        self.poll_reloads_and_apply(queue);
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

    pub(in crate::tfl) fn follow_ground(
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
        self.caches.bump_ground_version();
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
            w.follow_ground(device, queue, &self.cell_flags, &self.terrain_mesh);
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
        self.follow_detail(device, queue, map);
        self.follow_water(device, queue, map);
        self.follow_ground(device, queue, replay);
        self.water_time = frame_time;
        if let Some(r) = replay {
            self.caches.live.ensure(r);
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
                    &self.caches.live,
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
            let entry = self.caches.view_region.resolve(
                camera,
                self.render_size,
                (0, 0),
                self.cells,
                self.caches.ground_version,
                &self.cell_flags,
            );
            (entry.version, Some(entry.frustum))
        } else {
            (0, None)
        };

        let cells = self.cells;
        let cell_flags = &self.cell_flags;
        let sun = self.look.lighting.as_ref().and_then(|l| l.sun);
        let sun_shadow_info = sun.map(|sun| {
            let aspect = if self.render_size.1 > 0 {
                self.render_size.0 as f32 / self.render_size.1 as f32
            } else {
                4.0 / 3.0
            };
            let sun_dir = sun.direction();
            let bounds = crate::world_assembly::compute_sun_shadow_bounds(
                camera,
                aspect,
                sun_dir,
                &self.terrain_mesh,
                |x, z| tfl_ground_height_at(cells, cell_flags, x, z),
            );
            (bounds, bounds.caster_xz_bounds(sun_dir))
        });
        self.prepared_sun_bounds = sun_shadow_info.map(|(bounds, _)| super::PreparedSunBounds {
            camera: camera.clone(),
            size: self.render_size,
            sun,
            bounds,
        });
        let sun_caster_xz = sun_shadow_info.map(|(_, xz)| xz);

        self.framed.clear();
        self.scratch.dynamic_objects.clear();
        self.scratch.dynamic_scenery_shadows.clear();
        self.scratch.dynamic_shadows.clear();
        self.scratch.local_ground.clear();

        if let Some(r) = replay {
            self.prepare_replay_objects(
                map,
                r,
                fraction,
                cull_region_ver,
                cull_frustum,
                sun_caster_xz,
            );
        } else {
            let (cols, rows) = self.cells;
            let cells = &self.cell_flags;
            let cell_at = |(x, y): (i32, i32)| {
                let (c, r) = (x >> 10, y >> 10);
                (c >= 0 && r >= 0 && (c as u32) < cols && (r as u32) < rows)
                    .then(|| cells.get(r as usize * cols as usize + c as usize))
                    .flatten()
            };
            self.scratch
                .dynamic_objects
                .reserve(self.sprites.out.sprites.len());
            for o in &self.sprites.out.sprites {
                let cell = cell_at((o.world[0], o.world[1])).map(|c| c.flags);
                let rule = ObjectRule {
                    reflected: ObjectRule::reflects(RULES, cell),
                    ..ObjectRule::PLAIN
                };
                self.scratch.dynamic_objects.push((*o, rule, true));
            }
        }

        for l in &self.markers.ground {
            if let Some(o) = self
                .sprites
                .local_sprite(map, l.collection, l.sequence, l.point)
            {
                self.scratch.local_ground.push((o, ObjectRule::PLAIN));
            }
        }
        if let Some(r) = replay {
            self.follow_effects(map, r, camera, (eye, fraction));
        }
        self.grow_atlas(device, queue);

        let axes = camera.view_axes();
        let rows = EngineViewRows::from_camera_axes(axes.0, axes.1, axes.2);

        self.caches.glow_scratch.clear();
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
                sprites.overlays_into(
                    &l.surfaces,
                    engine_eye,
                    rows.depth,
                    &mut self.caches.glow_scratch,
                );
            }
            self.caches.glow_scratch.extend(
                self.bolts
                    .overlays(&|x, y| sim.mesh_height(x, y).map_or(0, |h| i32::from(h as i16))),
            );
        }
        if self.caches.glow_scratch != self.glow {
            std::mem::swap(&mut self.glow, &mut self.caches.glow_scratch);
            self.caches.bump_glow_version();
        }

        if self.ground.is_some() && replay.and_then(TflReplay::sim).is_some() {
            let static_ver = (
                self.caches.shadow.static_version,
                if self.scratch.dynamic_scenery_shadows.is_empty() {
                    0
                } else {
                    self.caches.shadow.dynamic_version
                },
            );
            if self.caches.applied_static_version != Some(static_ver) {
                let scenery = merge_sorted_shadows(
                    &self.caches.tick.static_scenery_shadows,
                    &self.scratch.dynamic_scenery_shadows,
                    0,
                );
                self.caches.pending_static_shadows = Some(scenery);
                self.caches.applied_static_version = Some(static_ver);
            }
            let dynamic_ver = (
                self.caches.shadow.static_version,
                self.caches.shadow.dynamic_version,
                self.caches.glow_version,
            );
            if self.caches.applied_dynamic_version != Some(dynamic_ver) {
                let mut dynamic = merge_sorted_shadows(
                    &self.caches.tick.static_unit_shadows,
                    &self.scratch.dynamic_shadows,
                    self.glow.len(),
                );
                dynamic.extend(self.glow.iter().cloned());
                self.caches.pending_dynamic_shadows = Some(dynamic);
                self.caches.applied_dynamic_version = Some(dynamic_ver);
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
            sun_caster_xz,
        );
    }

    fn prepare_replay_objects(
        &mut self,
        map: &TflMap,
        r: &TflReplay,
        fraction: i32,
        cull_region_ver: u64,
        cull_frustum: Option<TflViewFrustum>,
        sun_caster_xz: Option<([f32; 2], [f32; 2])>,
    ) {
        let tick = r.tick();
        let observer = r.observer();
        if self
            .caches
            .sight_cache
            .as_ref()
            .is_none_or(|(t, o, _)| *t != tick || *o != observer)
        {
            let computed = r
                .sim()
                .and_then(|s| crate::world_view::tfl::film_sight(s, observer));
            self.caches.sight_cache = Some((tick, observer, computed));
        }

        let interp_enabled = crate::sprite_interp::enabled();
        let glides = self.glide && interp_enabled && glide_allowed();
        let has_ground = self.ground.is_some();
        let detail = self.look.detail_shadows();
        self.caches.shadow.begin_detail(detail);

        let tick_key = TflTickCacheKey {
            live_version: self.caches.live.version(),
            ground_version: self.caches.ground_version,
            observer,
            glides,
            interp_enabled,
            has_ground,
            detail_shadows: detail,
        };

        let (cols, rows_count) = self.cells;
        let sim = r.sim();

        if self.caches.tick.key != Some(tick_key) {
            self.caches.tick.static_objects.clear();
            self.caches.tick.static_scenery_shadows.clear();
            self.caches.tick.static_unit_shadows.clear();
            self.caches.tick.dynamic_entries.clear();
            self.caches.tick.visible_static_key = None;
            self.caches.tick.offscreen_sun_rect_key = None;
            self.caches.tick.offscreen_sun_static_key = None;

            let mut static_shadow_slot = 0usize;
            let mut static_shadows_changed = false;
            let sight = self
                .caches
                .sight_cache
                .as_ref()
                .and_then(|(_, _, s)| s.as_ref());

            for (live_index, &(_id, ref base)) in self.caches.live.live_slice().iter().enumerate() {
                let moving_slot = self.caches.live.moving_slot(live_index);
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
                    self.caches.tick.dynamic_entries.push(DynamicTickEntry {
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
                    Some(s) => RULES.sight.rule(flags, s.bits_at((x, y))),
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
                        self.caches
                            .shadow
                            .resolve_static(static_shadow_slot, key, || {
                                shadow_shape_of(sprites, &drawn, detail)
                            });
                    static_shadow_slot += 1;
                    static_shadows_changed |= changed;
                    if let Some(s) = shadow {
                        if live_obj.is_some_and(|o| o.kind == 1) {
                            self.caches
                                .tick
                                .static_scenery_shadows
                                .push((drawn.object, s));
                        } else {
                            self.caches.tick.static_unit_shadows.push((drawn.object, s));
                        }
                    }
                }

                self.caches
                    .tick
                    .static_objects
                    .push(StaticTickObject { drawn, rule, still });
            }

            if has_ground {
                self.caches
                    .shadow
                    .finish_static(static_shadow_slot, static_shadows_changed);
            }
            self.caches.tick.static_caster_grid =
                TflStaticCasterGrid::build(&self.caches.tick.static_objects, self.cells);
            self.caches.tick.key = Some(tick_key);
            self.caches.tick.version = self.caches.tick.version.wrapping_add(1);
        }

        let sight = self
            .caches
            .sight_cache
            .as_ref()
            .and_then(|(_, _, s)| s.as_ref());
        let cells_across = r.cells_across();
        let cull_region = cull_frustum
            .and_then(|_| self.caches.view_region.get_by_version(cull_region_ver))
            .map(|e| &e.region);

        let mut dyn_shadow_slot = 0usize;
        let mut dyn_shadows_changed = false;
        self.scratch
            .dynamic_objects
            .reserve(self.caches.tick.dynamic_entries.len());

        for entry in &self.caches.tick.dynamic_entries {
            let mut drawn = self.caches.live.interpolate_one(
                entry.live_index,
                entry.moving_slot,
                cells_across,
                fraction,
            );
            let flags = drawn.flags;
            let [x, y, _] = drawn.world;
            let obj_index = drawn.object as usize;
            let seen = match sight {
                Some(s) => RULES.sight.rule(flags, s.bits_at((x, y))),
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
            let is_offscreen_sun_caster = !visible
                && rule.own
                && !rule.half
                && sun_caster_xz.is_some_and(|(cmin, cmax)| {
                    drawn.position[0] >= cmin[0]
                        && drawn.position[0] <= cmax[0]
                        && drawn.position[2] >= cmin[1]
                        && drawn.position[2] <= cmax[1]
                });

            if !visible && !shadow_eligible && !is_framed && !is_offscreen_sun_caster {
                let still = live_obj.is_none_or(|l| l.velocity == [0; 3]);
                self.scratch.dynamic_objects.push((drawn, rule, still));
                continue;
            }

            if visible || is_framed || is_offscreen_sun_caster {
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
                    self.caches
                        .shadow
                        .resolve_dynamic(dyn_shadow_slot, key, || {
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
                        self.scratch.dynamic_scenery_shadows.push((drawn.object, s));
                    } else {
                        self.scratch.dynamic_shadows.push((drawn.object, s));
                    }
                }
            }

            let still = live_obj.is_none_or(|l| l.velocity == [0; 3]);
            self.scratch.dynamic_objects.push((drawn, rule, still));
        }

        if has_ground {
            self.caches
                .shadow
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
                self.caches.live.live_slice(),
                &framed_ids,
            );
            for frame in &self.markers.framed {
                let target = frame.object as i32;
                let found = self
                    .scratch
                    .dynamic_objects
                    .binary_search_by_key(&target, |(o, _, _)| o.object)
                    .ok()
                    .map(|i| {
                        let (o, rule, _) = &self.scratch.dynamic_objects[i];
                        (o.position, o.flags, *rule)
                    })
                    .or_else(|| {
                        self.caches
                            .tick
                            .static_objects
                            .binary_search_by_key(&target, |s| s.drawn.object)
                            .ok()
                            .map(|i| {
                                let s = &self.caches.tick.static_objects[i];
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
        sun_caster_xz: Option<([f32; 2], [f32; 2])>,
    ) {
        let cull_region = cull_frustum
            .and_then(|_| self.caches.view_region.get_by_version(cull_region_ver))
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

        let draw_shadow_only = |sprites: &TflSprites,
                                atlas: &mandrake_render::TextureAtlas,
                                o: &DrawnObject|
         -> Option<BillboardInstance> {
            let frame = ObjectFrame {
                sprites: &TflObjectSprites {
                    sprites,
                    atlas,
                    reflection: None,
                },
                camera_ground: eye,
                axes,
                tick: time as i32,
                local_time: 0,
                stopped: false,
            };
            let ObjectDraw { own: Some(own), .. } = object_draw(o, &frame, rows)? else {
                return None;
            };
            mandrake_render::is_sun_shadow_caster_billboard(&own).then_some(own)
        };

        self.sun_shadow_casters.clear();
        self.scratch.dynamic_drawn.clear();
        for (o, rule, still) in &self.scratch.dynamic_objects {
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
                if let Some((cmin, cmax)) = sun_caster_xz
                    && rule.own
                    && !rule.half
                    && o.position[0] >= cmin[0]
                    && o.position[0] <= cmax[0]
                    && o.position[2] >= cmin[1]
                    && o.position[2] <= cmax[1]
                    && let Some(own) = draw_shadow_only(&self.sprites, &self.atlas, o)
                {
                    self.sun_shadow_casters.push(own);
                }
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
                self.scratch.dynamic_drawn.push(item);
            }
        }

        self.drawn.clear();
        if has_replay {
            let static_key = (self.caches.tick.version, cull_region_ver, self.atlas_images);
            if self.caches.tick.visible_static_key != Some(static_key) {
                self.caches.tick.visible_static_drawn.clear();
                self.caches.tick.rippling_static_indices.clear();
                let has_ripple = self.ripple.is_some();
                for (idx, s) in self.caches.tick.static_objects.iter().enumerate() {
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
                        self.caches.tick.rippling_static_indices.push(idx);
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
                        self.caches.tick.visible_static_drawn.push(item);
                    }
                }
                self.caches.tick.visible_static_key = Some(static_key);
            }

            if let (Some(xz), Some(reg), Some(frustum)) = (sun_caster_xz, cull_region, cull_frustum)
            {
                let (quant_key, (qmin, qmax)) = crate::world_assembly::quantize_caster_xz(xz);
                let rect_key = (self.caches.tick.version, quant_key);
                if self.caches.tick.offscreen_sun_rect_key != Some(rect_key) {
                    self.caches.tick.static_caster_grid.collect_xz_indices(
                        self.cells,
                        qmin,
                        qmax,
                        &mut self.caches.tick.offscreen_sun_rect_indices,
                    );
                    self.caches.tick.offscreen_sun_rect_key = Some(rect_key);
                }
                let off_key = (
                    self.caches.tick.version,
                    cull_region_ver,
                    self.atlas_images,
                    quant_key,
                );
                if self.caches.tick.offscreen_sun_static_key != Some(off_key) {
                    self.caches.tick.offscreen_sun_static_drawn.clear();
                    for &idx in &self.caches.tick.offscreen_sun_rect_indices {
                        let s = &self.caches.tick.static_objects[idx as usize];
                        if !s.rule.own
                            || s.rule.half
                            || s.drawn.position[0] < qmin[0]
                            || s.drawn.position[0] > qmax[0]
                            || s.drawn.position[2] < qmin[1]
                            || s.drawn.position[2] > qmax[1]
                        {
                            continue;
                        }
                        if object_in_view(
                            reg,
                            &frustum,
                            &s.drawn,
                            s.rule.reflected,
                            self.sprites
                                .cull_bounds(s.drawn.collection, s.drawn.sequence),
                            0.0,
                        ) {
                            continue;
                        }
                        if let Some(own) = draw_shadow_only(&self.sprites, &self.atlas, &s.drawn) {
                            self.caches.tick.offscreen_sun_static_drawn.push(own);
                        }
                    }
                    self.caches.tick.offscreen_sun_static_key = Some(off_key);
                }
                self.sun_shadow_casters
                    .extend_from_slice(&self.caches.tick.offscreen_sun_static_drawn);
            }

            self.scratch.rippling_drawn.clear();
            for &idx in &self.caches.tick.rippling_static_indices {
                let s = &self.caches.tick.static_objects[idx];
                if let Some(item) = draw_one(
                    &self.sprites,
                    &self.atlas,
                    self.ripple.as_ref(),
                    self.reflection_tint,
                    &s.drawn,
                    s.rule,
                    s.still,
                ) {
                    self.scratch.rippling_drawn.push(item);
                }
            }

            let a = &self.caches.tick.visible_static_drawn;
            let b = &self.scratch.dynamic_drawn;
            let c = &self.scratch.rippling_drawn;
            self.drawn
                .reserve(a.len() + b.len() + c.len() + self.scratch.local_ground.len());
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
                .reserve(self.scratch.dynamic_drawn.len() + self.scratch.local_ground.len());
            for item in &self.scratch.dynamic_drawn {
                self.drawn.push((item.1, item.2, item.3));
            }
        }

        for (o, rule) in &self.scratch.local_ground {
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
        self.poll_reloads_and_apply(queue);
        self.pump_streaming(device, queue);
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
        if !std::mem::replace(&mut self.detail_applied, true) {
            self.terrain_renderer
                .set_detail(device, queue, self.look.detail.as_deref());
        }
        let (pending_static, pending_dynamic) = self.caches.take_pending_shadows();
        let ground = &mut self.ground;
        let models = &self.models;
        let cells = self.cells;
        let cell_flags = &self.cell_flags;
        let sun = self.look.lighting.as_ref().and_then(|l| l.sun);
        let baked_shadow_scale =
            crate::scenery_billboards::baked_shadow_scale_for_sun(sun.map(|s| s.shadow_strength));
        let precomputed_sun_bounds = self
            .prepared_sun_bounds
            .as_ref()
            .filter(|p| p.camera == *camera && p.size == size && p.sun == sun)
            .map(|p| p.bounds);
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
                sun_shadow_bounds: precomputed_sun_bounds,
            },
            &mut None,
            |x, z| tfl_ground_height_at(cells, cell_flags, x, z),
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
                        baked_shadow_scale,
                    );
                }
            },
            || {
                let draws = models.draws();
                WorldModels {
                    opaque: draws.clone(),
                    category2: draws.clone(),
                    translucent: draws,
                    reflections: models.reflection_draws(),
                    ..Default::default()
                }
            },
        );
        if !frame.point_shadows.is_empty() && self.point_shadow_atlas.ensure_allocated(device) {
            self.terrain_renderer
                .attach_point_shadow_atlas(device, &self.point_shadow_atlas);
        }
        if frame.sun_shadow.is_some() && self.sun_shadow_map.ensure_allocated(device) {
            self.terrain_renderer
                .attach_sun_shadow_map(device, &self.sun_shadow_map);
        }
        mandrake_render::GtaoPass::prepare_slot(
            &mut self.gtao,
            device,
            queue,
            targets.depth,
            size,
            self.terrain_renderer.config.target_format,
            camera,
            self.look.view.ao_config,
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
                queue: Some(queue),
                point_shadow_atlas: Some(&self.point_shadow_atlas),
                sun_shadow_map: Some(&self.sun_shadow_map),
                gtao: self.gtao.as_ref(),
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
        self.look
            .update_ambient_pulse(replay, self.water_time.fraction);
        let (scale, local_light_intensity) = match self.look.lit().copied() {
            Some(lighting) => (
                crate::lighting::LightScaleMode::Night(lighting.light_intensity),
                lighting.light_intensity,
            ),
            None if self.look.daytime_bounce_enabled() => match self.look.active_ambient_pulse() {
                Some(pulse) => {
                    let resolved =
                        crate::lighting::apply_ambient_pulse([1.0, 1.0, 1.0], false, Some(pulse));
                    let map_intensity = crate::lighting::DEFAULT_LIGHT_INTENSITY;
                    (
                        crate::lighting::LightScaleMode::Blended {
                            blend: resolved.ambient_blend,
                            map_intensity,
                        },
                        crate::fire_fx::lerp_f32(
                            TFL_DAYTIME_LOCAL_LIGHT_INTENSITY,
                            map_intensity,
                            resolved.ambient_blend,
                        ),
                    )
                }
                None => (
                    crate::lighting::LightScaleMode::Daytime,
                    TFL_DAYTIME_LOCAL_LIGHT_INTENSITY,
                ),
            },
            None => return,
        };
        let frame = world_frame(self.cells);
        let proj_config = &self.look.projectile_lighting;
        let fires = self
            .fires
            .get_or_insert_with(|| crate::lighting::tfl::TflFires::of(&map.archive));
        let live_ver = replay.map(|_| self.caches.live.version());
        let cache_key = (live_ver, self.look.projectile_lighting_gen);
        if self.caches.lit_projectiles_version != Some(cache_key) {
            self.caches.lit_projectiles.clear();
            if let Some(sim) = replay.and_then(TflReplay::sim) {
                for (_, p) in sim.projectiles.iter() {
                    let Some(def) = p.definition else {
                        continue;
                    };
                    let emits = match proj_config
                        .resolve_projectile(mandrake_tag::tfl::Game::Tfl, def)
                    {
                        crate::lighting::ProjectileLightResolution::Configured(Some(_)) => true,
                        crate::lighting::ProjectileLightResolution::Heuristic => fires.lights(def),
                        crate::lighting::ProjectileLightResolution::Disabled
                        | crate::lighting::ProjectileLightResolution::Configured(None) => false,
                    };
                    if emits {
                        self.caches.lit_projectiles.push((p.object, def));
                    }
                }
            }
            self.caches.lit_projectiles_version = Some(cache_key);
        }

        let time_seconds =
            self.water_time.live as f32 / 30.0 + (self.water_time.fraction as f32 / 65536.0) / 30.0;

        let mut lightning_lights = Vec::new();
        if let Some(sim) = replay.and_then(TflReplay::sim) {
            lightning_lights = crate::lighting::tfl_lightning_lights_from(
                sim.lightning.iter().map(|(_, b)| b),
                |tag| {
                    map.tag(b"ligh", tag)
                        .and_then(|d| {
                            d.get(0x0c..0x10)
                                .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as i32)
                        })
                        .unwrap_or(8)
                },
                frame,
                scale,
                time_seconds,
                proj_config,
            );
        }

        self.scratch.fire_lights.clear();
        if !self.caches.lit_projectiles.is_empty() {
            for &(obj_idx, def) in &self.caches.lit_projectiles {
                let target = obj_idx as i32;
                let found = self
                    .scratch
                    .dynamic_objects
                    .binary_search_by_key(&target, |(o, _, _)| o.object)
                    .ok()
                    .map(|i| {
                        let (o, rule, _) = &self.scratch.dynamic_objects[i];
                        (o, *rule)
                    })
                    .or_else(|| {
                        self.caches
                            .tick
                            .static_objects
                            .binary_search_by_key(&target, |s| s.drawn.object)
                            .ok()
                            .map(|i| {
                                let s = &self.caches.tick.static_objects[i];
                                (&s.drawn, s.rule)
                            })
                    });
                if let Some((o, rule)) = found
                    && rule.own
                    && !o.hidden
                    && o.sequence != 0xff
                {
                    let world_pos = frame.from_engine(o.world.map(|c| c as f32));
                    let res = proj_config.resolve_projectile(mandrake_tag::tfl::Game::Tfl, def);
                    if let Some(light) = tfl_projectile_light(
                        scale,
                        res,
                        world_pos,
                        o.velocity != [0, 0, 0],
                        obj_idx as u32,
                        time_seconds,
                    ) {
                        match scale {
                            crate::lighting::LightScaleMode::Daytime
                            | crate::lighting::LightScaleMode::Blended { .. } => {
                                push_tfl_daytime_deduped(&mut self.scratch.fire_lights, light);
                            }
                            crate::lighting::LightScaleMode::Night(_) => {
                                self.scratch.fire_lights.push(light);
                            }
                        }
                    }
                }
            }
        }
        let focus = camera.target;
        let (surfaces, sprites) = match self.local.as_ref() {
            Some(l) => (l.surfaces.as_slice(), l.sprites.as_ref()),
            None => (&[][..], None),
        };
        let none = crate::projectile_local::LocalSprites::default();
        if matches!(
            scale,
            crate::lighting::LightScaleMode::Daytime
                | crate::lighting::LightScaleMode::Blended { .. }
        ) {
            let local_lights = crate::lighting::scene_lights_with_config(
                surfaces,
                sprites.unwrap_or(&none),
                frame,
                focus,
                &[],
                local_light_intensity,
                mandrake_tag::tfl::Game::Tfl,
                Some(proj_config),
            );
            self.lights = merge_tfl_daytime_lights(
                lightning_lights,
                &mut self.scratch.fire_lights,
                local_lights,
                focus,
            );
            return;
        }
        lightning_lights.sort_by(|a, b| {
            let da = (a.pos[0] - focus[0]).powi(2)
                + (a.pos[1] - focus[1]).powi(2)
                + (a.pos[2] - focus[2]).powi(2);
            let db = (b.pos[0] - focus[0]).powi(2)
                + (b.pos[1] - focus[1]).powi(2)
                + (b.pos[2] - focus[2]).powi(2);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        });
        lightning_lights.truncate(crate::lighting::MAX_ACTIVE_LIGHTS);

        let remaining = crate::lighting::MAX_ACTIVE_LIGHTS.saturating_sub(lightning_lights.len());
        if remaining > 0 {
            let rest = crate::lighting::scene_lights_with_config(
                surfaces,
                sprites.unwrap_or(&none),
                frame,
                focus,
                &self.scratch.fire_lights,
                local_light_intensity,
                mandrake_tag::tfl::Game::Tfl,
                Some(proj_config),
            );
            lightning_lights.extend(rest.into_iter().take(remaining));
        }
        self.lights = lightning_lights;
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
            .caches
            .view_region
            .resolve(
                camera,
                self.view_size,
                (0, 0),
                self.cells,
                self.caches.ground_version,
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
        if !self.sun_shadow_casters.is_empty() {
            lists
                .sun_shadow_casters
                .extend_from_slice(&self.sun_shadow_casters);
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
            let entry = self.caches.view_region.resolve(
                camera,
                size,
                (0, 0),
                self.cells,
                self.caches.ground_version,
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

#[cfg(test)]
mod negative_light_tests {
    use super::*;
    use crate::lighting::projectiles::SparkStyle;
    use crate::lighting::{DAYTIME_BOUNCE_SCALE, LightScaleMode, ProjectileLightResolution};

    #[test]
    fn tfl_negative_projectile_lights_emit_and_preserve_polarity() {
        let spec = crate::lighting::ProjectileLightSpec {
            color: [1.0, 1.0, 1.0],
            radius: 12.0,
            intensity: -2.0,
            daytime_intensity: None,
            flicker: 0.0,
            glow: None,
            spark_style: SparkStyle::None,
        };
        let res = ProjectileLightResolution::Configured(Some(spec));
        let night = tfl_projectile_light(
            LightScaleMode::Night(1.0),
            res,
            [5.0, 1.0, 5.0],
            true,
            1,
            0.0,
        )
        .expect("night negative light");
        assert!((night.color[3] - (-2.0)).abs() < 1e-6);

        let day = tfl_projectile_light(LightScaleMode::Daytime, res, [5.0, 1.0, 5.0], true, 1, 0.0)
            .expect("daytime negative light");
        assert!((day.color[3] - (-2.0 * DAYTIME_BOUNCE_SCALE)).abs() < 1e-6);

        let zero_spec = crate::lighting::ProjectileLightSpec {
            intensity: 0.0,
            daytime_intensity: Some(-1.2),
            ..spec
        };
        assert!(
            tfl_projectile_light(
                LightScaleMode::Night(1.0),
                ProjectileLightResolution::Configured(Some(zero_spec)),
                [5.0, 1.0, 5.0],
                false,
                2,
                0.0,
            )
            .is_none()
        );
        let day_only = tfl_projectile_light(
            LightScaleMode::Daytime,
            ProjectileLightResolution::Configured(Some(zero_spec)),
            [5.0, 1.0, 5.0],
            false,
            2,
            0.0,
        )
        .expect("daytime-only negative light");
        assert!((day_only.color[3] - (-1.2)).abs() < 1e-6);

        let mut fire_lights = Vec::new();
        let neg_weak = mandrake_render::PointLight {
            pos: [5.0, 1.0, 5.0, 8.0],
            color: [1.0, 1.0, 1.0, -0.8],
        };
        let neg_strong = mandrake_render::PointLight {
            pos: [5.5, 1.0, 5.0, 10.0],
            color: [1.0, 1.0, 0.2, -2.2],
        };
        let pos_overlap = mandrake_render::PointLight {
            pos: [5.2, 1.0, 5.0, 8.0],
            color: [1.0, 0.55, 0.15, 0.9],
        };
        push_tfl_daytime_deduped(&mut fire_lights, neg_weak);
        push_tfl_daytime_deduped(&mut fire_lights, neg_strong);
        push_tfl_daytime_deduped(&mut fire_lights, pos_overlap);
        assert_eq!(fire_lights.len(), 2);
        assert!(fire_lights.contains(&neg_strong));
        assert!(fire_lights.contains(&pos_overlap));

        let local_pos = mandrake_render::PointLight {
            pos: [5.1, 1.0, 5.0, 8.0],
            color: [1.0, 0.55, 0.15, 0.2],
        };
        let mut neg_only = vec![neg_strong];
        let merged =
            merge_tfl_daytime_lights(Vec::new(), &mut neg_only, vec![local_pos], [5.0, 0.0, 5.0]);
        assert_eq!(merged.len(), 2);
        assert!(merged.iter().any(|l| l.color[3] < 0.0));
        assert!(merged.iter().any(|l| l.color[3] > 0.0));
    }
}
