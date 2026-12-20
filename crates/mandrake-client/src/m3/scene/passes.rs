use mandrake_common::FourCC;
use mandrake_m3_render::point_shadow::{
    M3_POINT_SHADOW_CASTER_RADIUS_MARGIN, M3_POINT_SHADOW_SELF_EMITTER_CULL_RADIUS,
    M3_POINT_SHADOW_SELF_EMITTER_MAX_DY,
};
use mandrake_m3_render::shadow_map::M3StaticOccluderKey;
use mandrake_m3_render::{
    FireFrameParams, M3GroundMarkerDraw, M3SelectionTeamKind, M3SelectionUnitDraw,
    M3ShadowMapUniforms,
};
use mandrake_m3_sim::M3SimSnapshot;
use mandrake_render::{GtaoPass, PointLight, SceneUniforms};
use mandrake_tag::m3::TxstTag;
use mandrake_view::camera::Camera;

use crate::m3_hud::M3HudState;
use crate::ui_scale::{UiFilter, UiScale};

use super::super::effects::{DynamicBoneEffect, DynamicEffectOwner, DynamicLpgrInput};
use super::super::enhanced_fire::{
    EnhancedFireSink, collect_ground_fire_cells, sort_fire_volumes_back_to_front,
    sort_ground_fire_cards_back_to_front,
};
use super::super::map::{M3Map, tag_data};
use super::super::picking::monster_is_hidden_submerged_enemy;
use super::super::ragdoll::{M3RagdollManager, PendingVisualLpgr};
use super::super::skmd::{
    BoneEffectTag, MAX_CACHED_POSES_PER_SKMD, interpolate_projectile_transform, m3_fixed_to_world,
    skan_anim_clamps,
};
use super::collect::CollectVisibleModelsCtx;
use super::*;

impl M3GpuScene {
    pub(in crate::m3) fn reset_transient_vfx(&mut self) {
        self.extinguished_lpgrs.clear();
        self.last_lpgr_spawn_id = 0;
        self.dynamic_effects.reset();
        self.explosion_tracker.reset();
        self.ground_fire_birth.clear();
        self.last_ground_fire_t = None;
        self.footprint_tracker = M3FootprintTracker::default();
        if let Some(lightning) = self.lightning.as_mut() {
            lightning.clear();
        }
    }

    pub(in crate::m3) fn reset_for_rewind(&mut self, queue: &wgpu::Queue, map: &M3Map) {
        self.reset_transient_vfx();
        self.painted_blood_marks = 0;
        self.painted_ground_stains = 0;
        if self.terrain_stains.is_some()
            && let Some(tex) = self.landscape_tex.as_ref()
            && let Some(txst_id) = map.mesh.terrain_txst
            && let Some(raw) = tag_data(&map.archive, b"txst", txst_id)
            && let Ok(txst) = TxstTag::from_bytes(&raw)
            && let Some((w, h, rgba)) = build_m3_landscape_rgba(&map.mesh.mesh, &txst, None)
        {
            tex.write_region(
                queue,
                mandrake_view::landscape::PixelRect {
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                },
                &rgba,
            );
            self.terrain_stains = Some(M3TerrainStainSurface::new(
                w,
                h,
                map.mesh.mesh.cell_width,
                map.mesh.mesh.cell_height,
                rgba,
            ));
        }
    }

    pub(in crate::m3) fn paint_stains(
        &mut self,
        queue: &wgpu::Queue,
        map: &M3Map,
        blood_marks: &[mandrake_m3_sim::M3BloodMark],
        ground_stains: &[mandrake_m3_sim::M3GroundStain],
    ) {
        if blood_marks.is_empty() && ground_stains.is_empty() {
            return;
        }
        let (Some(surface), Some(tex)) =
            (self.terrain_stains.as_mut(), self.landscape_tex.as_ref())
        else {
            return;
        };
        self.scratch_stain_dirty.clear();
        for mark in blood_marks {
            if let Some(rect) = surface.apply_blood_mark(
                &map.mesh.mesh,
                mark.x,
                mark.y,
                mark.r,
                mark.g,
                mark.b,
                mark.intensity,
            ) {
                self.scratch_stain_dirty.push(rect);
            }
        }
        for stain in ground_stains {
            let stacks = self
                .stain_txst_cache
                .entry(stain.txst_tag)
                .or_insert_with(|| {
                    tag_data(&map.archive, b"txst", stain.txst_tag)
                        .and_then(|d| TxstTag::from_bytes(&d).ok())
                        .map(|txst| {
                            txst.stacks
                                .iter()
                                .filter_map(|s| {
                                    let t = s.textures.first()?;
                                    let rgba = t.decode_rgba().ok()?;
                                    Some((u32::from(t.width), u32::from(t.height), rgba))
                                })
                                .collect()
                        })
                        .unwrap_or_default()
                });
            if stacks.is_empty() {
                continue;
            }
            let hash = (stain.tick as usize).wrapping_mul(2_654_435_761)
                ^ (stain.x as usize).wrapping_mul(224_682_251)
                ^ (stain.y as usize).wrapping_mul(3_266_489_917);
            let (sw, sh, ref srgba) = stacks[hash % stacks.len()];
            let orientation = ((hash >> 8) & 0x7) as u8;
            if let Some(rect) = surface.apply_texture_stain(
                &map.mesh.mesh,
                stain.x,
                stain.y,
                sw,
                sh,
                srgba,
                orientation,
            ) {
                self.scratch_stain_dirty.push(rect);
            }
        }
        self.stain_coalescer.upload_dirty_rects(
            surface,
            &self.scratch_stain_dirty,
            |rect, rgba| {
                tex.write_region(queue, rect, rgba);
            },
        );
    }

    pub(in crate::m3) fn update_footprints(
        &mut self,
        queue: &wgpu::Queue,
        map: &M3Map,
        snap: &M3SimSnapshot,
    ) {
        let adv = self
            .footprint_tracker
            .advance(&map.archive, snap, &mut self.scratch_footprints);
        if !adv.stepped && !adv.rewound {
            return;
        }
        let snow_weather = self
            .weather_rain
            .as_ref()
            .is_some_and(M3WeatherRain::is_snow);
        let (Some(surface), Some(tex)) =
            (self.terrain_stains.as_mut(), self.landscape_tex.as_ref())
        else {
            return;
        };
        self.scratch_stain_dirty.clear();
        if adv.rewound {
            surface.clear_footprints(&mut self.scratch_stain_dirty);
        }
        for fp in &self.scratch_footprints {
            surface.apply_footprint(
                &map.mesh.mesh,
                fp.fixed_x,
                fp.fixed_y,
                fp.intensity,
                snap.tick,
                snow_weather,
                &mut self.scratch_stain_dirty,
            );
        }
        surface.fade_footprints(snap.tick, &mut self.scratch_stain_dirty);
        self.stain_coalescer.upload_dirty_rects(
            surface,
            &self.scratch_stain_dirty,
            |rect, rgba| {
                tex.write_region(queue, rect, rgba);
            },
        );
    }

    pub(super) fn collect_base_lights(
        &mut self,
        map: &M3Map,
        snapshot: Option<&M3SimSnapshot>,
        cam_target: [f32; 3],
        t_sec: f32,
        candidate_lights: &mut Vec<(f32, PointLight)>,
    ) {
        if let Some(snap) = snapshot {
            for (idx, ll) in snap.local_lights.iter().enumerate() {
                if let Some((lp, flickers)) = self.resolve_loli_light(&map.archive, ll.tag) {
                    let pos = m3_fixed_to_world(&map.mesh.mesh, ll.x, ll.y, ll.z);
                    let mut intensity = lp.intensity;
                    if flickers {
                        intensity *= flicker_multiplier(t_sec, idx as f32 * 1.37);
                    }
                    let pl = PointLight {
                        pos: [pos[0], pos[1] + 0.6, pos[2], lp.radius_cells],
                        color: [lp.color[0], lp.color[1], lp.color[2], intensity],
                    };
                    candidate_lights.push((light_sort_key(&pl, cam_target), pl));
                }
            }
        } else {
            for l in &self.local_lights {
                let mut pl = l.base;
                if l.flickers {
                    pl.color[3] *= flicker_multiplier(t_sec, l.phase);
                }
                candidate_lights.push((light_sort_key(&pl, cam_target), pl));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_effects(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &M3Map,
        snapshot: Option<&M3SimSnapshot>,
        prev_snapshot: Option<&M3SimSnapshot>,
        alpha: f32,
        cam_eye: [f32; 3],
        cam_target: [f32; 3],
        cull_radius_sq: f32,
        camera_frustum: &Frustum,
        sim_tick: u32,
        rewound: bool,
        t_sec: f32,
        ragdolls: Option<&M3RagdollManager>,
        pending_visual_lpgrs: &[PendingVisualLpgr],
        dynamic_lpgrs: &mut Vec<DynamicBoneEffect>,
        candidate_lights: &mut Vec<(f32, PointLight)>,
    ) {
        if rewound {
            self.extinguished_lpgrs.clear();
            self.last_lpgr_spawn_id = 0;
            self.dynamic_effects.reset();
            self.ground_fire_birth.clear();
            self.last_ground_fire_t = None;
        }
        self.last_lpgr_tick = sim_tick;

        for ev in pending_visual_lpgrs {
            let owner_color = self
                .resolve_unit_team_colors(&map.archive, ev.unit_tag, ev.team_colors)
                .0;
            let chain =
                std::sync::Arc::clone(self.lpgr_cache.entry(ev.lpgr_tag).or_insert_with(|| {
                    std::sync::Arc::new(walk_lpgr_chain(&map.archive, ev.lpgr_tag))
                }));
            self.dynamic_effects.spawn_detached(
                &map.archive,
                &map.mesh.mesh,
                ev.world_pos,
                ev.facing,
                &chain,
                owner_color,
                ev.seed,
                false,
                None,
            );
        }

        if let Some(snap) = snapshot {
            for ev in &snap.lpgr_spawns {
                if ev.id <= self.last_lpgr_spawn_id {
                    continue;
                }
                self.last_lpgr_spawn_id = ev.id;
                let world_pos = m3_fixed_to_world(&map.mesh.mesh, ev.x, ev.y, ev.z);
                let owner_color = self
                    .resolve_unit_team_colors(&map.archive, ev.unit_tag, ev.team_colors)
                    .0;
                let chain =
                    std::sync::Arc::clone(self.lpgr_cache.entry(ev.lpgr_tag).or_insert_with(
                        || std::sync::Arc::new(walk_lpgr_chain(&map.archive, ev.lpgr_tag)),
                    ));
                let seed = self.next_detached_seed;
                self.next_detached_seed = self.next_detached_seed.wrapping_add(1);
                let target_bounds =
                    ev.target_bounds
                        .map(|tb| mandrake_m3_render::LpgrTargetBounds {
                            origin_fixed: tb.origin,
                            radius: tb.radius,
                            min_z: tb.min_z,
                            max_z: tb.max_z,
                        });
                self.dynamic_effects.spawn_detached(
                    &map.archive,
                    &map.mesh.mesh,
                    world_pos,
                    ev.facing,
                    &chain,
                    owner_color,
                    seed,
                    ev.start_fade_out,
                    target_bounds,
                );
            }

            let interp_prev = prev_snapshot.filter(|ps| ps.tick < snap.tick);
            if let Some(ps) = interp_prev {
                let lookup_key = (ps.tick, ps.projectiles.len());
                if self.prev_proj_lookup_key != Some(lookup_key) {
                    self.prev_proj_lookup.clear();
                    for (pi, pp) in ps.projectiles.iter().enumerate() {
                        self.prev_proj_lookup.insert(pp.object_index, pi);
                    }
                    self.prev_proj_lookup_key = Some(lookup_key);
                }
            }
            for (proj_idx, p) in snap.projectiles.iter().enumerate() {
                let Some(lpgr_tag) = self.resolve_proj_contrail_lpgr(&map.archive, p.proj_tag)
                else {
                    continue;
                };
                let prev_p = interp_prev.and_then(|ps| {
                    let &pi = self.prev_proj_lookup.get(&p.object_index)?;
                    ps.projectiles.get(pi).filter(|pp| {
                        pp.proj_tag == p.proj_tag && pp.object_generation == p.object_generation
                    })
                });
                let tumbler_pos = ragdolls
                    .and_then(|rm| rm.sim_gib_tumbler_pos((p.object_index, p.object_generation)));
                let render_world_pos = tumbler_pos.unwrap_or_else(|| {
                    interpolate_projectile_transform(&map.mesh.mesh, prev_p, p, alpha).pos
                });
                let sim_world_pos =
                    tumbler_pos.unwrap_or_else(|| m3_fixed_to_world(&map.mesh.mesh, p.x, p.y, p.z));
                let spawn_prev_world_pos = if tumbler_pos.is_none()
                    && prev_p.is_none()
                    && (p.vx != 0 || p.vy != 0 || p.vz != 0)
                {
                    Some(interpolate_projectile_transform(&map.mesh.mesh, None, p, 0.0).pos)
                } else {
                    None
                };
                let dx = render_world_pos[0] - cam_target[0];
                let dz = render_world_pos[2] - cam_target[2];
                if dx * dx + dz * dz <= cull_radius_sq {
                    let (pcol, _) =
                        self.resolve_unit_team_colors(&map.archive, p.unit_tag, p.team_colors);
                    let contrail_owner = if p.skelmodel_id != 0 {
                        DynamicEffectOwner::SkelModel(p.skelmodel_id)
                    } else {
                        DynamicEffectOwner::Projectile(p.object_index)
                    };
                    let contrail_seed = if p.skelmodel_id != 0 {
                        p.skelmodel_id as usize
                    } else {
                        proj_idx
                    };
                    let world_vel = Some([
                        -(f32::from(p.vx) / 512.0) * 30.0,
                        (f32::from(p.vz) / 512.0) * 30.0,
                        (f32::from(p.vy) / 512.0) * 30.0,
                    ]);
                    dynamic_lpgrs.push(DynamicBoneEffect {
                        owner: contrail_owner,
                        slot: 0x2000,
                        render_world_pos,
                        sim_world_pos,
                        spawn_prev_world_pos,
                        world_vel,
                        tag: BoneEffectTag::Lpgr(lpgr_tag),
                        phase: (contrail_seed as f32) * 1.37 + 0.19,
                        owner_color: pcol,
                    });
                }
            }
        }

        let mut dynamic_emitters = std::mem::take(&mut self.scratch_dynamic_emitters);
        dynamic_emitters.clear();
        let mut lpgr_lights = std::mem::take(&mut self.scratch_lpgr_lights);
        lpgr_lights.clear();
        for eff in dynamic_lpgrs.drain(..) {
            let render_pos = eff.render_world_pos;
            let world_vel = eff.world_vel;
            let phase = eff.phase;
            let owner_color = eff.owner_color;
            match eff.tag {
                BoneEffectTag::Loli(loli_id) => {
                    if let Some((lp, flickers)) = self.resolve_loli_light(&map.archive, loli_id) {
                        let mut intensity = lp.intensity;
                        if flickers {
                            intensity *= flicker_multiplier(t_sec, phase);
                        }
                        let pl = PointLight {
                            pos: [render_pos[0], render_pos[1], render_pos[2], lp.radius_cells],
                            color: [lp.color[0], lp.color[1], lp.color[2], intensity],
                        };
                        candidate_lights.push((light_sort_key(&pl, cam_target), pl));
                    }
                }
                BoneEffectTag::Lpgr(lpgr_tag) => {
                    let chain =
                        std::sync::Arc::clone(self.lpgr_cache.entry(lpgr_tag).or_insert_with(
                            || std::sync::Arc::new(walk_lpgr_chain(&map.archive, lpgr_tag)),
                        ));
                    for (chain_idx, desc) in chain.sprites.iter().copied().enumerate() {
                        let key = (eff.owner, lpgr_tag, eff.slot, chain_idx);
                        if self.extinguished_lpgrs.contains(&key) {
                            continue;
                        }
                        dynamic_emitters.push(DynamicLpgrInput {
                            key,
                            render_world_pos: render_pos,
                            sim_world_pos: eff.sim_world_pos,
                            spawn_prev_world_pos: eff.spawn_prev_world_pos,
                            world_vel,
                            desc,
                            phase,
                            owner_color,
                        });
                    }
                    if !chain.lights.is_empty() {
                        let z_offset = chain.z_offset;
                        lpgr_lights.push((
                            (eff.owner, lpgr_tag, eff.slot),
                            render_pos,
                            z_offset,
                            phase,
                            chain,
                        ));
                    }
                }
            }
        }

        let fire_enabled = self.enhanced_fire.is_some();
        let mut fire_ground_cards = std::mem::take(&mut self.scratch_fire_ground_cards);
        let mut fire_vols = std::mem::take(&mut self.scratch_fire_volumes);
        let mut fire_sparks = std::mem::take(&mut self.scratch_fire_sparks);
        fire_ground_cards.clear();
        fire_vols.clear();
        fire_sparks.clear();

        self.dynamic_effects.update_with_fire(
            device,
            queue,
            &mut self.billboard_renderer,
            &map.archive,
            &map.mesh.mesh,
            &dynamic_emitters,
            &mut self.extinguished_lpgrs,
            cam_eye,
            cam_target,
            sim_tick,
            alpha,
            fire_enabled.then_some(EnhancedFireSink {
                ground_cards: &mut fire_ground_cards,
                volumes: &mut fire_vols,
                sparks: &mut fire_sparks,
                t_sec,
            }),
        );
        self.scratch_dynamic_emitters = dynamic_emitters;

        for ((owner, lpgr_tag, slot), pos, _chain_z_offset, phase, chain) in lpgr_lights.drain(..) {
            for light in &chain.lights {
                if let Some(chain_idx) = light.sprite_idx
                    && self
                        .extinguished_lpgrs
                        .contains(&(owner, lpgr_tag, slot, chain_idx))
                {
                    continue;
                }
                if let Some((lp, flickers)) = self.resolve_loli_light(&map.archive, light.loli_tag)
                {
                    let mut intensity = lp.intensity * 1.45;
                    if flickers {
                        intensity *= flicker_multiplier(t_sec, phase);
                    }
                    let pl = PointLight {
                        pos: [
                            pos[0],
                            pos[1] + light.z_offset + 0.25,
                            pos[2],
                            lp.radius_cells,
                        ],
                        color: [lp.color[0], lp.color[1], lp.color[2], intensity],
                    };
                    candidate_lights.push((light_sort_key(&pl, cam_target), pl));
                }
            }
        }
        self.scratch_lpgr_lights = lpgr_lights;
        let mut detached_lights = std::mem::take(&mut self.scratch_detached_lights);
        detached_lights.clear();
        detached_lights.extend(self.dynamic_effects.detached_lights());
        for (pos, z_offset, phase, loli_id, fade_scale) in detached_lights.drain(..) {
            if let Some((lp, flickers)) = self.resolve_loli_light(&map.archive, loli_id) {
                let mut intensity = lp.intensity * 1.45 * fade_scale;
                if flickers {
                    intensity *= flicker_multiplier(t_sec, phase);
                }
                let pl = PointLight {
                    pos: [pos[0], pos[1] + z_offset + 0.25, pos[2], lp.radius_cells],
                    color: [lp.color[0], lp.color[1], lp.color[2], intensity],
                };
                candidate_lights.push((light_sort_key(&pl, cam_target), pl));
            }
        }
        self.scratch_detached_lights = detached_lights;
        if let Some(effects) = self.effects.as_mut() {
            if snapshot.is_some() {
                effects.instances_buf.clear();
            } else {
                effects.update_with_fire(
                    device,
                    queue,
                    &mut self.billboard_renderer,
                    &map.mesh.mesh,
                    sim_tick,
                    alpha,
                    cam_target,
                    cull_radius_sq,
                    fire_enabled.then_some(EnhancedFireSink {
                        ground_cards: &mut fire_ground_cards,
                        volumes: &mut fire_vols,
                        sparks: &mut fire_sparks,
                        t_sec,
                    }),
                );
            }
        }
        if let Some(snap) = snapshot {
            let proj_interp_prev = if alpha < 0.9999 { prev_snapshot } else { None };
            if let Some(ps) = proj_interp_prev {
                let lookup_key = (ps.tick, ps.projectiles.len());
                if self.prev_proj_lookup_key != Some(lookup_key) {
                    self.prev_proj_lookup.clear();
                    for (pi, pp) in ps.projectiles.iter().enumerate() {
                        self.prev_proj_lookup.insert(pp.object_index, pi);
                    }
                    self.prev_proj_lookup_key = Some(lookup_key);
                }
            }
            self.proj_sprites.update_with_contrail_scratch(
                device,
                queue,
                &mut self.billboard_renderer,
                map,
                snap,
                proj_interp_prev,
                &self.prev_proj_lookup,
                alpha,
                cam_eye,
                cam_target,
                cull_radius_sq,
                Some(camera_frustum),
                fire_enabled.then_some(EnhancedFireSink {
                    ground_cards: &mut fire_ground_cards,
                    volumes: &mut fire_vols,
                    sparks: &mut fire_sparks,
                    t_sec,
                }),
                &mut self.contrail_scratch,
            );
        }
        if fire_enabled {
            if let Some(snap) = snapshot {
                collect_ground_fire_cells(
                    &map.mesh.mesh,
                    &snap.fire_cells,
                    cam_target,
                    cull_radius_sq,
                    sim_tick,
                    t_sec,
                    &mut self.ground_fire_birth,
                    &mut self.ground_fire_stamp,
                    &mut self.last_ground_fire_t,
                    &mut fire_ground_cards,
                    &mut fire_sparks,
                );
            }
            sort_ground_fire_cards_back_to_front(&mut fire_ground_cards, cam_eye);
            sort_fire_volumes_back_to_front(&mut fire_vols, cam_eye);
        }
        self.scratch_fire_ground_cards = fire_ground_cards;
        self.scratch_fire_volumes = fire_vols;
        self.scratch_fire_sparks = fire_sparks;
        if let Some(grsp) = self.grsp.as_mut() {
            grsp.update(
                device,
                queue,
                &mut self.billboard_renderer,
                &map.mesh.mesh,
                cam_target,
            );
        }
        if let Some(rain) = self.weather_rain.as_mut() {
            rain.update(
                device,
                queue,
                &mut self.billboard_renderer,
                &map.mesh.mesh,
                cam_eye,
                cam_target,
                sim_tick,
                alpha,
                snapshot,
            );
        }
    }

    pub(super) fn update_lights(
        &mut self,
        queue: &wgpu::Queue,
        camera_frustum: &Frustum,
        uniforms: &mut SceneUniforms,
        candidate_lights: &mut Vec<(f32, PointLight)>,
    ) {
        candidate_lights.retain(|(_, pl)| {
            pl.pos[3] > 0.001
                && camera_frustum.intersects_sphere([pl.pos[0], pl.pos[1], pl.pos[2]], pl.pos[3])
        });
        candidate_lights.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.scratch_active_lights.clear();
        for (_, pl) in candidate_lights.drain(..) {
            if self.scratch_active_lights.len() >= mandrake_m3_render::model::M3_MAX_LOCAL_LIGHTS {
                break;
            }
            let duplicate = self.scratch_active_lights.iter().any(|existing| {
                (existing.pos[0] - pl.pos[0]).abs() < 0.05
                    && (existing.pos[1] - pl.pos[1]).abs() < 0.05
                    && (existing.pos[2] - pl.pos[2]).abs() < 0.05
                    && (existing.pos[3] - pl.pos[3]).abs() < 0.05
            });
            if duplicate {
                continue;
            }
            self.scratch_active_lights.push(pl);
        }
        let lights_changed = self.scratch_active_lights.len() != self.uploaded_local_lights.len()
            || self
                .scratch_active_lights
                .iter()
                .zip(self.uploaded_local_lights.iter())
                .any(|(a, b)| {
                    a.pos.map(f32::to_bits) != b.pos.map(f32::to_bits)
                        || a.color.map(f32::to_bits) != b.color.map(f32::to_bits)
                });
        if lights_changed {
            self.m3_model_renderer
                .update_local_lights(queue, &self.scratch_active_lights);
            if let Some(detail) = self.m3_detail.as_ref() {
                detail.update_local_lights(queue, &self.scratch_active_lights);
            }
            self.uploaded_local_lights.clear();
            self.uploaded_local_lights
                .extend_from_slice(&self.scratch_active_lights);
            #[cfg(test)]
            {
                self.local_lights_upload_count = self.local_lights_upload_count.wrapping_add(1);
            }
        }
        let scene_light_count = self
            .scratch_active_lights
            .len()
            .min(mandrake_render::MAX_LIGHTS);
        if scene_light_count > 0 {
            uniforms.lights[..scene_light_count]
                .copy_from_slice(&self.scratch_active_lights[..scene_light_count]);
            uniforms.ambient_tint = [1.0, 1.0, 1.0, 1.0];
            uniforms.light_params[0] = scene_light_count as u32;
        }
        self.terrain_renderer.update_uniforms(queue, uniforms);
    }

    pub(in crate::m3) fn set_target_object_highlight(
        &mut self,
        highlight: Option<M3SelectionUnitDraw>,
    ) {
        self.target_object_highlight = highlight;
    }

    pub(in crate::m3) fn set_show_all_status_bars(&mut self, show: bool) {
        self.show_all_status_bars = show;
    }

    pub(super) fn selection_bounds_for_unit(
        &mut self,
        archive: &TagArchive,
        skmd_tag: Option<FourCC>,
        skmd_part: u16,
        mons_tag: FourCC,
        fallback_radius: f32,
    ) -> (f32, f32) {
        let resolved_skmd = skmd_tag.or_else(|| {
            *self.mons_selection_skmd.entry(mons_tag).or_insert_with(|| {
                tag_data(archive, b"mons", mons_tag)
                    .and_then(|raw| mandrake_tag::m3::M3MonsterVisuals::from_bytes(&raw).ok())
                    .and_then(|vis| vis.skmd_tag)
            })
        });
        if let Some(skmd_id) = resolved_skmd {
            let parts = self
                .skmd_selection_bounds
                .entry(skmd_id)
                .or_insert_with(|| {
                    tag_data(archive, b"skmd", skmd_id)
                        .map(|raw| parse_skmd_selection_bounds(&raw))
                        .unwrap_or_default()
                });
            if let Some(&(sel_r, sel_h)) =
                parts.get(usize::from(skmd_part)).or_else(|| parts.first())
                && sel_r > 0.0
            {
                let height = if sel_h > 0.0 { sel_h } else { sel_r * 1.75 };
                return (sel_r, height);
            }
        }
        let radius = fallback_radius.max(0.45);
        (radius, radius * 1.75)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_selection_rings(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &M3Map,
        snapshot: Option<&M3SimSnapshot>,
        hud_state: &M3HudState,
        ground_markers: &[M3GroundMarkerDraw],
        camera_yaw: f32,
        t_sec: f32,
    ) {
        if let Some(gm) = self.ground_markers.as_mut() {
            gm.update(device, queue, &map.mesh.mesh, ground_markers);
        }
        if self.selection_rings.is_some() {
            let any_unit_ring = self.show_all_status_bars
                || hud_state.units.iter().any(|u| u.selected || u.hovered);
            self.scratch_selection_units.clear();
            if any_unit_ring {
                let local_team = hud_state.local_team;
                let is_mp = hud_state.is_multiplayer;
                self.scratch_unit_selection_extras.clear();
                if let Some(snap) = snapshot {
                    self.scratch_unit_selection_extras.extend(
                        snap.monsters
                            .iter()
                            .filter(|m| {
                                m.active && !monster_is_hidden_submerged_enemy(m, local_team)
                            })
                            .map(|m| UnitSelectionExtra {
                                mana_fraction: m.mana_fraction,
                                floats: m.floats,
                                alive: m.alive,
                                skmd_tag: m.skmd_tag,
                                skmd_part: m.skmd_part,
                            }),
                    );
                }
                let extras_aligned =
                    self.scratch_unit_selection_extras.len() == hud_state.units.len();
                for (idx, u) in hud_state.units.iter().enumerate() {
                    if u.is_ambient || (local_team >= 0 && u.submerged && u.team != local_team) {
                        continue;
                    }
                    let extra = if extras_aligned {
                        self.scratch_unit_selection_extras[idx]
                    } else {
                        UnitSelectionExtra {
                            mana_fraction: None,
                            floats: false,
                            alive: true,
                            skmd_tag: None,
                            skmd_part: 0,
                        }
                    };
                    let show_status_bars = self.show_all_status_bars
                        && local_team >= 0
                        && u.team == local_team
                        && extra.alive
                        && u.health_fraction > 0.0;
                    if !(u.selected || u.hovered || show_status_bars) {
                        continue;
                    }
                    let team_kind = if local_team >= 0 && u.team == local_team {
                        if u.controllable {
                            M3SelectionTeamKind::ControllableAlly
                        } else {
                            M3SelectionTeamKind::UncontrollableAlly
                        }
                    } else if is_mp {
                        if hud_state.is_allied_with_local(u.team) {
                            M3SelectionTeamKind::UncontrollableAlly
                        } else {
                            M3SelectionTeamKind::Enemy
                        }
                    } else {
                        match u.team {
                            1 => M3SelectionTeamKind::Enemy,
                            _ => M3SelectionTeamKind::UncontrollableAlly,
                        }
                    };
                    let (radius_cells, height_cells) = self.selection_bounds_for_unit(
                        &map.archive,
                        extra.skmd_tag,
                        extra.skmd_part,
                        u.mons_tag,
                        u.radius_cells,
                    );
                    self.scratch_selection_units.push(M3SelectionUnitDraw {
                        cell_xy: [u.cell_pos.0, u.cell_pos.1],
                        radius_cells,
                        height_cells,
                        team_kind,
                        selected: u.selected,
                        hovered: u.hovered,
                        show_status_bars,
                        // M3SelectionUnitDraw.submerged controls include_water on vitality columns,
                        // which the original engine enables for floating units rather than submerged ones.
                        submerged: extra.floats,
                        health_fraction: Some(u.health_fraction),
                        mana_fraction: extra.mana_fraction,
                    });
                }
            }
            if let Some(hl) = self.target_object_highlight {
                self.scratch_selection_units.push(hl);
            }
            if let Some(sr) = self.selection_rings.as_mut()
                && (!self.scratch_selection_units.is_empty() || sr.has_vertices())
            {
                sr.update(
                    device,
                    queue,
                    &map.mesh.mesh,
                    &self.scratch_selection_units,
                    camera_yaw,
                    M3SelectionAnimState::at_elapsed_secs(t_sec),
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_point_light_shadows(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &M3Map,
        snapshot: Option<&M3SimSnapshot>,
        cam_target: [f32; 3],
        sim_tick: u32,
        frame_id: u64,
        visible_dynamic: &[VisibleModelEntry],
        shadow_dynamic: &[VisibleModelEntry],
        ps_specs: &mut Vec<InstancedBatchSpec>,
    ) -> [(usize, usize); MAX_SHADOWED_POINT_LIGHTS] {
        let mut slot_spec_ranges = [(0usize, 0usize); MAX_SHADOWED_POINT_LIGHTS];
        ps_specs.clear();
        if !self.point_light_shadows_enabled || self.scratch_active_lights.is_empty() {
            self.point_shadow_atlas.upload_disabled(queue);
            self.last_selected_point_shadows = SelectedPointShadows::empty();
            return slot_spec_ranges;
        }
        let half_w = f32::from(map.mesh.mesh.cell_width) * 0.5;
        let half_d = f32::from(map.mesh.mesh.cell_height) * 0.5;
        let selected = select_shadowed_lights(
            &self.scratch_active_lights,
            cam_target,
            MAX_SHADOWED_POINT_LIGHTS,
            |x, z| map.mesh.mesh.terrain_height_at(half_w - x, z + half_d),
        );
        if selected.is_empty() {
            self.point_shadow_atlas.upload_disabled(queue);
            self.last_selected_point_shadows = selected;
            return slot_spec_ranges;
        }
        self.point_shadow_atlas.prepare_lights(queue, &selected);

        let mut ps_uniforms = std::mem::take(&mut self.scratch_point_shadow_uniforms);
        ps_uniforms.clear();
        let mut slot_entries = std::mem::take(&mut self.scratch_point_shadow_entries);
        let mut query_indices = std::mem::take(&mut self.scratch_point_shadow_scenery_indices);
        let mut dyn_keys = std::mem::take(&mut self.scratch_point_shadow_dyn_keys);
        let mut dedup_dynamic = std::mem::take(&mut self.scratch_point_shadow_dedup_dynamic);
        deduplicate_point_shadow_dynamic_entries(
            shadow_dynamic,
            visible_dynamic,
            &mut dyn_keys,
            &mut dedup_dynamic,
        );
        let self_cull_r_sq =
            M3_POINT_SHADOW_SELF_EMITTER_CULL_RADIUS * M3_POINT_SHADOW_SELF_EMITTER_CULL_RADIUS;

        for (slot, light) in selected
            .selected
            .iter()
            .take(MAX_SHADOWED_POINT_LIGHTS)
            .enumerate()
        {
            slot_entries.clear();
            let origin = light.origin;
            let max_r = light.z_far;
            let is_self_emitter = |pos: [f32; 3]| -> bool {
                let ex = pos[0] - origin[0];
                let ey = pos[1] - origin[1];
                let ez = pos[2] - origin[2];
                ex * ex + ez * ez < self_cull_r_sq && ey.abs() < M3_POINT_SHADOW_SELF_EMITTER_MAX_DY
            };

            if let Some(snap) = snapshot {
                self.scenery_spatial.static_grid.query_sphere_into(
                    origin,
                    max_r,
                    &mut query_indices,
                );
                for &idx_u32 in &query_indices {
                    let idx = idx_u32 as usize;
                    let Some(c) = self
                        .scenery_transform_cache
                        .get(idx)
                        .and_then(|o| o.as_ref())
                        .copied()
                    else {
                        continue;
                    };
                    let dx = c.bound_center[0] - origin[0];
                    let dy = c.bound_center[1] - origin[1];
                    let dz = c.bound_center[2] - origin[2];
                    let limit = max_r + c.bound_radius;
                    if dx * dx + dy * dy + dz * dz > limit * limit || is_self_emitter(c.world_pos) {
                        continue;
                    }
                    let pose_key =
                        if let Some(cur_anim) = snap.scenery.get(idx).and_then(|s| s.anim_index) {
                            let s = &snap.scenery[idx];
                            let clamp = s.anim_clamped
                                || skan_anim_clamps(
                                    self.skmd_cache[c.skmd_idx].skan.as_deref(),
                                    cur_anim,
                                );
                            self.ensure_cached_pose(
                                device,
                                c.skmd_idx,
                                c.part_idx,
                                Some(usize::from(cur_anim)),
                                f32::from(s.frame_index) + s.frame_frac,
                                clamp,
                                frame_id,
                            )
                        } else {
                            self.ensure_cached_pose(
                                device, c.skmd_idx, c.part_idx, None, 0.0, false, frame_id,
                            )
                        };
                    slot_entries.push(VisibleModelEntry {
                        skmd_idx: c.skmd_idx,
                        part_idx: c.part_idx,
                        pose_ref: PoseBufferRef::Cached(pose_key),
                        alpha_tested: c.alpha_tested,
                        uniforms: c.uniforms,
                        shadow_anchor: None,
                    });
                }
            } else {
                for idx in 0..self.placed_models.len() {
                    let (
                        world_pos,
                        skmd_idx,
                        part_idx,
                        model_matrix,
                        anim_index,
                        frame_offset,
                        animated,
                    ) = {
                        let p = &self.placed_models[idx];
                        (
                            p.world_pos,
                            p.skmd_idx,
                            p.part_idx,
                            p.model_matrix,
                            p.anim_index,
                            p.frame_offset,
                            p.animated,
                        )
                    };
                    let bounds = self.ensure_part_bounds(skmd_idx, part_idx);
                    let scale = mat4_max_scale(&model_matrix);
                    let bound_center = transform_point_mat4(&model_matrix, bounds.center);
                    let bound_radius = bounds.mesh_radius * scale * 1.25 + 1.0;
                    let dx = bound_center[0] - origin[0];
                    let dy = bound_center[1] - origin[1];
                    let dz = bound_center[2] - origin[2];
                    let limit = max_r + bound_radius;
                    if dx * dx + dy * dy + dz * dz > limit * limit || is_self_emitter(world_pos) {
                        continue;
                    }
                    let frame = if animated {
                        sim_tick as usize + frame_offset
                    } else {
                        0
                    };
                    let pose_key = self.ensure_cached_pose(
                        device,
                        skmd_idx,
                        part_idx,
                        anim_index,
                        frame as f32,
                        false,
                        frame_id,
                    );
                    if let Some(part) = self.skmd_cache[skmd_idx].parts.get(part_idx) {
                        slot_entries.push(VisibleModelEntry {
                            skmd_idx,
                            part_idx,
                            pose_ref: PoseBufferRef::Cached(pose_key),
                            alpha_tested: part.gpu.alpha_tested,
                            uniforms: M3ModelUniforms::from_matrix(model_matrix),
                            shadow_anchor: None,
                        });
                    }
                }
            }

            let dyn_limit = max_r + M3_POINT_SHADOW_CASTER_RADIUS_MARGIN;
            let dyn_limit_sq = dyn_limit * dyn_limit;
            for entry in &dedup_dynamic {
                let pos = [
                    entry.uniforms.model_matrix[3][0],
                    entry.uniforms.model_matrix[3][1],
                    entry.uniforms.model_matrix[3][2],
                ];
                let dx = pos[0] - origin[0];
                let dy = pos[1] - origin[1];
                let dz = pos[2] - origin[2];
                if dx * dx + dy * dy + dz * dz > dyn_limit_sq || is_self_emitter(pos) {
                    continue;
                }
                slot_entries.push(*entry);
            }

            let spec_start = ps_specs.len();
            pack_instanced_batches(&mut slot_entries, true, &mut ps_uniforms, ps_specs);
            slot_spec_ranges[slot] = (spec_start, ps_specs.len());
        }

        if !ps_uniforms.is_empty() && ps_uniforms != self.uploaded_point_shadow_uniforms {
            self.point_shadow_instance_buffer
                .upload(device, queue, &ps_uniforms);
            self.uploaded_point_shadow_uniforms.clear();
            self.uploaded_point_shadow_uniforms
                .extend_from_slice(&ps_uniforms);
            #[cfg(all(test, feature = "slow-tests"))]
            {
                self.point_shadow_upload_count = self.point_shadow_upload_count.wrapping_add(1);
            }
        }
        self.scratch_point_shadow_uniforms = ps_uniforms;
        self.scratch_point_shadow_entries = slot_entries;
        self.scratch_point_shadow_scenery_indices = query_indices;
        self.scratch_point_shadow_dyn_keys = dyn_keys;
        self.scratch_point_shadow_dedup_dynamic = dedup_dynamic;
        self.last_selected_point_shadows = selected;
        slot_spec_ranges
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode_main_pass(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        color: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        shadow_uniforms: &M3ShadowMapUniforms,
        has_static_batches: bool,
        static_bundle_epoch: u64,
        static_batches: Option<&[M3InstancedBatch<'_>]>,
        static_occluder_batches: &[M3InstancedBatch<'_>],
        dynamic_batches: &[M3InstancedBatch<'_>],
        shadow_dynamic_batches: &[M3InstancedBatch<'_>],
        translucent_batches: &[M3InstancedBatch<'_>],
        point_shadow_batches: &[M3InstancedBatch<'_>],
        point_shadow_slot_ranges: &[(usize, usize); MAX_SHADOWED_POINT_LIGHTS],
    ) {
        let terrain_vb = self
            .lowered_terrain_vb
            .as_ref()
            .unwrap_or(&self.terrain_mesh.vertex_buffer);
        // Static structures have their ground darkening baked into the landscape lightmap;
        // swaying trees and dynamic actors cast projected shadow-map silhouettes onto terrain
        // and onto static structures, occluded by terrain and static geometry.
        self.shadow_map.upload_uniforms(queue, shadow_uniforms);
        let static_buf = self.static_instance_buffer.buffer();
        let static_occ_buf = self.static_occluder_instance_buffer.buffer();
        let dynamic_buf = self.dynamic_instance_buffer.buffer();
        if !shadow_dynamic_batches.is_empty() {
            let occluder_key = M3StaticOccluderKey::new(
                shadow_uniforms.light_view_proj,
                self.applied_mesh_height_epoch,
                self.terrain_mesh.num_indices,
                self.static_occluder_manifest_epoch,
            );
            self.shadow_map.render_static_occluders_cached(
                encoder,
                occluder_key,
                &self.terrain_mesh,
                terrain_vb,
                static_occ_buf,
                static_occluder_batches,
            );
        }
        self.shadow_map
            .render_shadow_map(encoder, dynamic_buf, shadow_dynamic_batches);

        if !self.last_selected_point_shadows.is_empty() {
            let ps_buf = self.point_shadow_instance_buffer.buffer();
            let mut slot_draws = [M3PointShadowSlotDraws::empty(); MAX_SHADOWED_POINT_LIGHTS];
            let count = self
                .last_selected_point_shadows
                .len()
                .min(MAX_SHADOWED_POINT_LIGHTS);
            for (slot, &(start, end)) in point_shadow_slot_ranges.iter().take(count).enumerate() {
                if start < end {
                    slot_draws[slot] = M3PointShadowSlotDraws::static_only(
                        ps_buf,
                        &point_shadow_batches[start..end],
                    );
                }
            }
            self.point_shadow_renderer.render_lights_per_slot(
                encoder,
                &self.point_shadow_atlas,
                &self.last_selected_point_shadows,
                &self.terrain_mesh,
                terrain_vb,
                &slot_draws[..count],
            );
        }

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Myth III Main Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color,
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

            if let Some(detail) = &self.m3_detail {
                detail.render_terrain(
                    &mut pass,
                    &self.terrain_renderer,
                    &self.terrain_mesh,
                    self.landscape_tex.as_ref().map(|t| &t.bind_group),
                    terrain_vb,
                );
            } else {
                self.terrain_renderer.render_terrain_with(
                    &mut pass,
                    &self.terrain_mesh,
                    self.landscape_tex.as_ref().map(|t| &t.bind_group),
                    terrain_vb,
                );
            }

            self.shadow_map.draw_on_terrain(
                &mut pass,
                &self.terrain_renderer.uniform_bind_group,
                &self.terrain_mesh,
                terrain_vb,
            );

            if has_static_batches {
                self.m3_model_renderer.draw_instanced_cached_bundle(
                    device,
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    static_buf,
                    static_bundle_epoch,
                    static_batches,
                );
            }
            self.m3_model_renderer.draw_instanced(
                &mut pass,
                &self.terrain_renderer.uniform_bind_group,
                dynamic_buf,
                dynamic_batches,
            );
            if has_static_batches {
                self.shadow_map.draw_on_models_cached_bundle(
                    device,
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    static_buf,
                    static_bundle_epoch,
                    static_batches,
                );
            }
            self.m3_model_renderer.draw_instanced_translucent(
                &mut pass,
                &self.terrain_renderer.uniform_bind_group,
                dynamic_buf,
                translucent_batches,
            );
        }
    }

    pub(super) fn render_atlas_billboards<'a>(
        &'a self,
        device: &wgpu::Device,
        pass: &mut wgpu::RenderPass<'a>,
        atlas: &'a mandrake_render::TextureAtlas,
        instances: &[mandrake_view::billboard::BillboardInstance],
        buf: &'a wgpu::Buffer,
        count: u32,
    ) {
        if count == 0 {
            return;
        }
        if atlas.shard_count() <= 1 {
            self.billboard_renderer.render_range(
                pass,
                Some(&self.terrain_renderer.uniform_bind_group),
                Some(atlas.shard_bind_group(0)),
                buf,
                0..count,
            );
            return;
        }
        let mut bound = false;
        mandrake_render::billboard::for_each_multi_shard_chunk(
            instances,
            0..count,
            false,
            0,
            |_| true,
            |keys, range| {
                self.billboard_renderer.render_multi_range(
                    device,
                    pass,
                    (!bound).then_some(&self.terrain_renderer.uniform_bind_group),
                    atlas,
                    None,
                    keys,
                    buf,
                    range,
                    false,
                    !bound,
                );
                bound = true;
            },
        );
    }

    pub(super) fn encode_billboard_pass(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        interface: &wgpu::TextureView,
        depth: &wgpu::TextureView,
    ) {
        let has_water = self.water.is_some();
        let has_grsp = self
            .grsp
            .as_ref()
            .is_some_and(|g| g.instances_buf.as_slice().is_some());
        let has_effects = self
            .effects
            .as_ref()
            .is_some_and(|e| e.instances_buf.as_slice().is_some());
        let has_dynamic_effects = self.dynamic_effects.instances_buf.as_slice().is_some()
            && self.dynamic_effects.atlas.is_some();
        let has_proj_sprites = self.proj_sprites.instances_buf.as_slice().is_some()
            && self.proj_sprites.atlas.is_some();
        let has_lightning = self.lightning.as_ref().is_some_and(|l| l.has_vertices());
        let has_rain = self
            .weather_rain
            .as_ref()
            .is_some_and(|r| r.instances_buf.as_slice().is_some());
        let has_ground_markers = self
            .ground_markers
            .as_ref()
            .is_some_and(|gm| gm.has_vertices());
        let has_selection_rings = self
            .selection_rings
            .as_ref()
            .is_some_and(|sr| sr.has_vertices());
        if has_water
            || has_grsp
            || has_effects
            || has_dynamic_effects
            || has_proj_sprites
            || has_lightning
            || has_rain
            || has_ground_markers
            || has_selection_rings
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Myth III Billboards Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: interface,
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
            if let Some(water) = &self.water {
                water.draw(&mut pass, &self.terrain_renderer.uniform_bind_group);
            }
            if let Some(gm) = &self.ground_markers
                && gm.has_vertices()
            {
                gm.draw(&mut pass, &self.terrain_renderer.uniform_bind_group);
            }
            if let Some(sr) = &self.selection_rings
                && sr.has_vertices()
            {
                sr.draw(&mut pass, &self.terrain_renderer.uniform_bind_group);
            }
            if let Some(grsp) = &self.grsp
                && let Some((buf, count)) = grsp.instances_buf.as_slice()
            {
                self.render_atlas_billboards(
                    device,
                    &mut pass,
                    &grsp.atlas,
                    &grsp.scratch_instances,
                    buf,
                    count,
                );
            }
            if let Some(effects) = &self.effects
                && let Some((buf, count)) = effects.instances_buf.as_slice()
            {
                self.render_atlas_billboards(
                    device,
                    &mut pass,
                    &effects.atlas,
                    &effects.scratch_instances,
                    buf,
                    count,
                );
            }
            if let (Some(atlas), Some((buf, count))) = (
                self.dynamic_effects.atlas.as_ref(),
                self.dynamic_effects.instances_buf.as_slice(),
            ) {
                self.render_atlas_billboards(
                    device,
                    &mut pass,
                    atlas,
                    &self.dynamic_effects.scratch_instances,
                    buf,
                    count,
                );
            }
            if let (Some(atlas), Some((buf, count))) = (
                self.proj_sprites.atlas.as_ref(),
                self.proj_sprites.instances_buf.as_slice(),
            ) {
                self.render_atlas_billboards(
                    device,
                    &mut pass,
                    atlas,
                    &self.proj_sprites.scratch_instances,
                    buf,
                    count,
                );
            }
            if let Some(lightning) = &self.lightning
                && lightning.has_vertices()
            {
                lightning
                    .renderer
                    .draw(&mut pass, &self.terrain_renderer.uniform_bind_group);
            }
            if let Some(rain) = &self.weather_rain
                && let Some((buf, count)) = rain.instances_buf.as_slice()
            {
                self.render_atlas_billboards(
                    device,
                    &mut pass,
                    &rain.atlas,
                    &rain.scratch_instances,
                    buf,
                    count,
                );
            }
        }
    }

    #[cfg(all(test, feature = "slow-tests"))]
    #[allow(clippy::too_many_arguments)]
    pub(in crate::m3) fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        color: &wgpu::TextureView,
        interface: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        ui: UiScale,
        ui_filter: Option<UiFilter>,
        camera: &Camera,
        map: &M3Map,
        snapshot: Option<&M3SimSnapshot>,
        prev_snapshot: Option<&M3SimSnapshot>,
        alpha: f32,
        hud_state: &M3HudState,
        ground_markers: &[M3GroundMarkerDraw],
        sim_tick: u32,
    ) -> usize {
        self.render_scaled(
            device,
            queue,
            encoder,
            color,
            interface,
            depth,
            None,
            ui,
            ui_filter,
            camera,
            map,
            snapshot,
            prev_snapshot,
            alpha,
            hud_state,
            ground_markers,
            sim_tick,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::m3) fn render_scaled(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        color: &wgpu::TextureView,
        interface: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        scene_scale: Option<&mandrake_render::SceneScaleTarget>,
        ui: UiScale,
        ui_filter: Option<UiFilter>,
        camera: &Camera,
        map: &M3Map,
        snapshot: Option<&M3SimSnapshot>,
        prev_snapshot: Option<&M3SimSnapshot>,
        alpha: f32,
        hud_state: &M3HudState,
        ground_markers: &[M3GroundMarkerDraw],
        sim_tick: u32,
        ragdolls: Option<&mut M3RagdollManager>,
    ) -> usize {
        self.render_scaled_with_replay_hud(
            device,
            queue,
            encoder,
            color,
            interface,
            depth,
            scene_scale,
            ui,
            ui_filter,
            camera,
            map,
            snapshot,
            prev_snapshot,
            alpha,
            hud_state,
            ground_markers,
            sim_tick,
            ragdolls,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::m3) fn render_scaled_with_replay_hud(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        color: &wgpu::TextureView,
        interface: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        scene_scale: Option<&mandrake_render::SceneScaleTarget>,
        ui: UiScale,
        ui_filter: Option<UiFilter>,
        camera: &Camera,
        map: &M3Map,
        snapshot: Option<&M3SimSnapshot>,
        prev_snapshot: Option<&M3SimSnapshot>,
        alpha: f32,
        hud_state: &M3HudState,
        ground_markers: &[M3GroundMarkerDraw],
        sim_tick: u32,
        mut ragdolls: Option<&mut M3RagdollManager>,
        replay_hud: Option<(
            &crate::replay_hud::ReplayHudState,
            &crate::replay_hud::ReplayStatsSnapshot,
            &crate::replay_hud::KillFeedLog,
        )>,
        dev_console: Option<(&crate::dev_console::DevConsole, bool)>,
    ) -> usize {
        self.render_frame_id = self.render_frame_id.wrapping_add(1);
        let frame_id = self.render_frame_id;
        if let Some(rm) = ragdolls.as_deref_mut() {
            self.sync_shared_skmds_to_ragdolls(rm);
        }
        let alpha = alpha.clamp(0.0, 1.0);
        let (width, height) = ui.window;
        let (scene_w, scene_h) =
            scene_scale.map_or((width, height), mandrake_render::SceneScaleTarget::size);
        let aspect = width as f32 / height.max(1) as f32;
        let t_sec = (sim_tick as f32 - (1.0 - alpha)).max(0.0) / 30.0;

        if let Some(water) = self.water.as_mut() {
            water.update_time(queue, t_sec);
        }

        if let Some(snap) = snapshot
            && snap.mesh_height_epoch != self.applied_mesh_height_epoch
            && !snap.mesh_cell_heights.is_empty()
        {
            let updates: Vec<(usize, i32, i16)> = snap
                .mesh_cell_heights
                .iter()
                .map(|c| (c.cell_index, c.render_height, c.media_height))
                .collect();
            let verts = self.lowered_terrain_verts.get_or_insert_with(|| {
                M3WaterRenderer::build_lowered_terrain_vertices(&self.terrain_mesh, &map.mesh.mesh)
            });
            let dirty_range =
                M3WaterRenderer::patch_terrain_ripple_heights(verts, &map.mesh.mesh, &updates);
            if let Some(vb) = self.lowered_terrain_vb.as_ref() {
                if let Some((start, end)) = dirty_range {
                    M3WaterRenderer::upload_terrain_ripple_slice(queue, vb, verts, start, end);
                }
            } else {
                self.lowered_terrain_vb = Some(
                    M3WaterRenderer::create_lowered_terrain_buffer_from_vertices(device, verts),
                );
            }
            if let Some(water) = self.water.as_mut() {
                water.patch_ripple_heights(queue, &map.mesh.mesh, &updates);
            }
            self.applied_mesh_height_epoch = snap.mesh_height_epoch;
        }

        let cam_target = camera.target;
        let cull_radius = BASE_MODEL_CULL_RADIUS.max(camera.distance * 2.5);
        let cull_radius_sq = cull_radius * cull_radius;

        let mut uniforms = SceneUniforms::from_camera(camera, aspect)
            .with_viewport(scene_w, scene_h)
            .with_fog(&self.fog);
        let shadow_extent = (camera.distance * 1.15).clamp(6.0, 32.0);
        let shadow_uniforms =
            self.shadow_map
                .compute_uniforms(&map.light, cam_target, shadow_extent);
        let camera_frustum = Frustum::from_view_proj(uniforms.view_proj);
        let shadow_frustum = Frustum::from_view_proj(shadow_uniforms.light_view_proj);
        let cam_eye = [
            uniforms.camera_pos[0],
            uniforms.camera_pos[1],
            uniforms.camera_pos[2],
        ];
        let mut candidate_lights = std::mem::take(&mut self.scratch_candidate_lights);
        candidate_lights.clear();
        self.collect_base_lights(map, snapshot, cam_target, t_sec, &mut candidate_lights);

        let mut visible_scenery = std::mem::take(&mut self.scratch_visible_scenery);
        visible_scenery.clear();
        let mut shadow_static = std::mem::take(&mut self.scratch_shadow_static);
        shadow_static.clear();
        let mut visible_dynamic = std::mem::take(&mut self.scratch_visible_dynamic);
        visible_dynamic.clear();
        let mut shadow_dynamic = std::mem::take(&mut self.scratch_shadow_dynamic);
        shadow_dynamic.clear();
        let mut visible_translucent = std::mem::take(&mut self.scratch_visible_translucent);
        visible_translucent.clear();
        let mut dynamic_lpgrs = std::mem::take(&mut self.scratch_dynamic_lpgrs);
        dynamic_lpgrs.clear();

        let rewound = sim_tick < self.last_lpgr_tick;

        if let Some(snap) = snapshot {
            self.sync_scenery_spatial_index(device, queue, map, snap);
        }
        let held_anim_alpha_bits = snapshot.and_then(|snap| {
            (self.scenery_spatial.has_held_anim_scenery
                && alpha < 0.9999
                && prev_snapshot
                    .is_some_and(|ps| !std::sync::Arc::ptr_eq(&ps.scenery, &snap.scenery)))
            .then_some(f32_norm_bits(alpha))
        });
        let static_cache_key = StaticSceneryCacheKey {
            has_snapshot: snapshot.is_some(),
            static_scenery_epoch: self.scenery_spatial.static_epoch,
            camera_vp_bits: mat4_norm_bits(uniforms.view_proj),
            shadow_vp_bits: mat4_norm_bits(shadow_uniforms.light_view_proj),
            cam_target_bits: vec3_norm_bits(cam_target),
            cull_radius_sq_bits: f32_norm_bits(cull_radius_sq),
            held_anim_alpha_bits,
        };
        let static_poses_safe = self.static_pose_skmds.iter().all(|&skmd_idx| {
            self.skmd_cache
                .get(skmd_idx)
                .is_some_and(|c| c.pose_cache.len() < MAX_CACHED_POSES_PER_SKMD)
        });
        let static_cache_hit = !rewound
            && !self.static_cache_has_dynamic_arena
            && static_poses_safe
            && self.static_cache_tick_dep.is_none_or(|t| t == sim_tick)
            && self.static_visibility_cache_key == Some(static_cache_key);
        #[cfg(test)]
        if static_cache_hit {
            self.static_visibility_cache_hits = self.static_visibility_cache_hits.wrapping_add(1);
        }

        let mut pending_visual_lpgrs = std::mem::take(&mut self.scratch_pending_visual_lpgrs);
        pending_visual_lpgrs.clear();
        let static_uses_sim_tick = self.collect_visible_models(&mut CollectVisibleModelsCtx {
            device,
            queue,
            map,
            snapshot,
            prev_snapshot,
            alpha,
            cam_target,
            cull_radius_sq,
            camera_frustum: &camera_frustum,
            shadow_frustum: &shadow_frustum,
            sim_tick,
            frame_id,
            local_team: hud_state.local_team,
            rewound,
            static_cache_hit,
            ragdolls: ragdolls.as_deref_mut(),
            visible_scenery: &mut visible_scenery,
            shadow_static: &mut shadow_static,
            visible_dynamic: &mut visible_dynamic,
            shadow_dynamic: &mut shadow_dynamic,
            visible_translucent: &mut visible_translucent,
            dynamic_lpgrs: &mut dynamic_lpgrs,
            pending_visual_lpgrs: &mut pending_visual_lpgrs,
        });
        if let Some(rm) = ragdolls.as_deref_mut() {
            self.sync_shared_skmds_to_ragdolls(rm);
        }

        self.update_effects(
            device,
            queue,
            map,
            snapshot,
            prev_snapshot,
            alpha,
            cam_eye,
            cam_target,
            cull_radius_sq,
            &camera_frustum,
            sim_tick,
            rewound,
            t_sec,
            ragdolls.as_deref(),
            &pending_visual_lpgrs,
            &mut dynamic_lpgrs,
            &mut candidate_lights,
        );
        self.scratch_pending_visual_lpgrs = pending_visual_lpgrs;
        self.scratch_dynamic_lpgrs = dynamic_lpgrs;

        self.update_lights(queue, &camera_frustum, &mut uniforms, &mut candidate_lights);
        self.scratch_candidate_lights = candidate_lights;

        self.update_selection_rings(
            device,
            queue,
            map,
            snapshot,
            hud_state,
            ground_markers,
            camera.yaw,
            t_sec,
        );
        if let Some(lightning) = self.lightning.as_mut() {
            if let Some(snap) = snapshot {
                let cam_pos = [
                    uniforms.camera_pos[0],
                    uniforms.camera_pos[1],
                    uniforms.camera_pos[2],
                ];
                lightning.update(device, queue, &map.mesh.mesh, &snap.lightning, cam_pos);
            } else {
                lightning.clear();
            }
        }

        let mut static_uniforms = std::mem::take(&mut self.scratch_static_uniforms);
        let mut static_specs = std::mem::take(&mut self.scratch_static_batch_specs);
        let mut static_occluder_uniforms =
            std::mem::take(&mut self.scratch_static_occluder_uniforms);
        let mut static_occluder_specs =
            std::mem::take(&mut self.scratch_static_occluder_batch_specs);

        if !static_cache_hit {
            static_uniforms.clear();
            static_specs.clear();
            pack_instanced_batches(
                &mut visible_scenery,
                true,
                &mut static_uniforms,
                &mut static_specs,
            );
            let static_uniforms_changed = static_uniforms != self.uploaded_static_uniforms;
            if static_uniforms_changed {
                self.static_instance_buffer
                    .upload(device, queue, &static_uniforms);
                self.uploaded_static_uniforms.clear();
                self.uploaded_static_uniforms
                    .extend_from_slice(&static_uniforms);
                self.static_upload_count = self.static_upload_count.wrapping_add(1);
            }

            static_occluder_uniforms.clear();
            static_occluder_specs.clear();
            pack_instanced_batches(
                &mut shadow_static,
                true,
                &mut static_occluder_uniforms,
                &mut static_occluder_specs,
            );
            let static_main_has_dynamic_arena = static_specs
                .iter()
                .any(|s| matches!(s.pose_ref, PoseBufferRef::DynamicArena(_)));
            let static_occ_has_dynamic_arena = static_occluder_specs
                .iter()
                .any(|s| matches!(s.pose_ref, PoseBufferRef::DynamicArena(_)));
            self.static_cache_has_dynamic_arena =
                static_main_has_dynamic_arena || static_occ_has_dynamic_arena;

            let static_occ_uniforms_changed =
                static_occluder_uniforms != self.uploaded_static_occluder_uniforms;
            if static_occ_uniforms_changed {
                self.static_occluder_instance_buffer.upload(
                    device,
                    queue,
                    &static_occluder_uniforms,
                );
                self.uploaded_static_occluder_uniforms.clear();
                self.uploaded_static_occluder_uniforms
                    .extend_from_slice(&static_occluder_uniforms);
            }
            if static_occ_uniforms_changed
                || static_occluder_specs != self.uploaded_static_occluder_specs
                || static_occ_has_dynamic_arena
            {
                self.uploaded_static_occluder_specs.clear();
                self.uploaded_static_occluder_specs
                    .extend_from_slice(&static_occluder_specs);
                self.static_occluder_manifest_epoch =
                    self.static_occluder_manifest_epoch.wrapping_add(1);
            }

            self.static_pose_skmds.clear();
            for spec in static_specs.iter().chain(static_occluder_specs.iter()) {
                if !self.static_pose_skmds.contains(&spec.skmd_idx) {
                    self.static_pose_skmds.push(spec.skmd_idx);
                }
            }
            let next_epoch = self.static_bundle_epoch.wrapping_add(1);
            self.static_bundle_epoch = if next_epoch == 0 { 1 } else { next_epoch };
            self.static_visibility_cache_key =
                (!self.static_cache_has_dynamic_arena).then_some(static_cache_key);
            self.static_cache_tick_dep = static_uses_sim_tick.then_some(sim_tick);
        }

        let mut dynamic_uniforms = std::mem::take(&mut self.scratch_dynamic_uniforms);
        dynamic_uniforms.clear();
        let mut dynamic_specs = std::mem::take(&mut self.scratch_dynamic_batch_specs);
        dynamic_specs.clear();
        let mut shadow_dynamic_specs = std::mem::take(&mut self.scratch_shadow_dynamic_batch_specs);
        shadow_dynamic_specs.clear();
        let mut translucent_specs = std::mem::take(&mut self.scratch_translucent_batch_specs);
        translucent_specs.clear();
        pack_instanced_batches(
            &mut visible_dynamic,
            true,
            &mut dynamic_uniforms,
            &mut dynamic_specs,
        );
        pack_shadow_instanced_batches(
            &mut shadow_dynamic,
            &map.light,
            &self.scratch_active_lights,
            &mut dynamic_uniforms,
            &mut shadow_dynamic_specs,
        );
        pack_instanced_batches(
            &mut visible_translucent,
            false,
            &mut dynamic_uniforms,
            &mut translucent_specs,
        );
        self.dynamic_instance_buffer
            .upload(device, queue, &dynamic_uniforms);

        if !self.dynamic_vertex_buffer.is_empty()
            && self.scratch_arena_manifest != self.uploaded_arena_manifest
        {
            self.dynamic_vertex_buffer.upload(device, queue);
            self.uploaded_arena_manifest.clear();
            self.uploaded_arena_manifest
                .extend_from_slice(&self.scratch_arena_manifest);
        }

        let mut point_shadow_specs = std::mem::take(&mut self.scratch_point_shadow_specs);
        let point_shadow_slot_ranges = self.prepare_point_light_shadows(
            device,
            queue,
            map,
            snapshot,
            cam_target,
            sim_tick,
            frame_id,
            &visible_dynamic,
            &shadow_dynamic,
            &mut point_shadow_specs,
        );

        let dynamic_vb = self.dynamic_vertex_buffer.buffer();
        let resolve_batches = |specs: &[InstancedBatchSpec]| -> Vec<M3InstancedBatch<'_>> {
            let mut out = Vec::with_capacity(specs.len());
            for spec in specs {
                let cached = &self.skmd_cache[spec.skmd_idx];
                let vb_and_offset = match spec.pose_ref {
                    PoseBufferRef::Cached(pose_key) => cached
                        .pose_cache
                        .get(&pose_key)
                        .map(|pose| (&pose.buffer, 0u64)),
                    PoseBufferRef::DynamicArena(byte_offset) => Some((dynamic_vb, byte_offset)),
                };
                if let (Some(part), Some((vb, vertex_offset))) =
                    (cached.parts.get(spec.part_idx), vb_and_offset)
                {
                    out.push(M3InstancedBatch {
                        part: &part.gpu,
                        vertex_buffer: vb,
                        vertex_offset,
                        instances: spec.start..spec.end,
                    });
                }
            }
            out
        };
        let occluder_key = M3StaticOccluderKey::new(
            shadow_uniforms.light_view_proj,
            self.applied_mesh_height_epoch,
            self.terrain_mesh.num_indices,
            self.static_occluder_manifest_epoch,
        );
        let static_bundle_epoch = if self.static_cache_has_dynamic_arena {
            0
        } else {
            self.static_bundle_epoch
        };
        let static_buf = self.static_instance_buffer.buffer();
        let has_static_batches = !static_specs.is_empty();
        let need_resolve_static = has_static_batches
            && (!static_cache_hit
                || static_bundle_epoch == 0
                || !self.m3_model_renderer.has_cached_static_bundle(
                    &self.terrain_renderer.uniform_bind_group,
                    static_buf,
                    static_bundle_epoch,
                )
                || (!shadow_dynamic_specs.is_empty()
                    && !self.shadow_map.has_cached_receiver_bundle(
                        &self.terrain_renderer.uniform_bind_group,
                        static_buf,
                        static_bundle_epoch,
                    )));
        let static_batches = need_resolve_static.then(|| resolve_batches(&static_specs));
        let static_occluder_batches = if self.shadow_map.is_static_occluder_cached(occluder_key) {
            Vec::new()
        } else {
            resolve_batches(&static_occluder_specs)
        };
        let dynamic_batches = resolve_batches(&dynamic_specs);
        let shadow_dynamic_batches = resolve_batches(&shadow_dynamic_specs);
        let translucent_batches = resolve_batches(&translucent_specs);
        let point_shadow_batches = if !self.last_selected_point_shadows.is_empty() {
            resolve_batches(&point_shadow_specs)
        } else {
            Vec::new()
        };

        let (scene_color, scene_interface, scene_depth) = match scene_scale {
            Some(scaled) => (
                scaled.color_view(),
                scaled.interface_view(),
                scaled.depth_view(),
            ),
            None => (color, interface, depth),
        };
        GtaoPass::prepare_slot(
            &mut self.gtao,
            device,
            queue,
            scene_depth,
            (scene_w, scene_h),
            self.scene_format,
            camera,
            self.ao_config,
        );
        let gtao_active = self.gtao.as_ref().is_some_and(GtaoPass::is_active);
        let main_pass_translucent = if gtao_active {
            &[][..]
        } else {
            &translucent_batches
        };
        self.encode_main_pass(
            device,
            queue,
            encoder,
            scene_color,
            scene_depth,
            &shadow_uniforms,
            has_static_batches,
            static_bundle_epoch,
            static_batches.as_deref(),
            &static_occluder_batches,
            &dynamic_batches,
            &shadow_dynamic_batches,
            main_pass_translucent,
            &point_shadow_batches,
            &point_shadow_slot_ranges,
        );
        if gtao_active && let Some(gtao) = self.gtao.as_ref() {
            gtao.encode(encoder, scene_color);
            if translucent_batches.iter().any(|b| !b.instances.is_empty()) {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Myth III Translucent Models Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: scene_color,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: scene_depth,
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
                self.m3_model_renderer.draw_instanced_translucent(
                    &mut pass,
                    &self.terrain_renderer.uniform_bind_group,
                    self.dynamic_instance_buffer.buffer(),
                    &translucent_batches,
                );
            }
        }
        self.encode_billboard_pass(device, encoder, scene_interface, scene_depth);
        if let Some(ef) = self.enhanced_fire.as_mut() {
            let vp = camera.view_proj_matrix(aspect);
            let inv_vp = vp
                .inverse()
                .unwrap_or(mandrake_view::camera::Mat4::IDENTITY);
            let wind = snapshot.map_or([0.0; 3], |s| {
                [
                    -(s.wind_velocity[0] as f32) / 65536.0,
                    s.wind_velocity[2] as f32 / 65536.0,
                    s.wind_velocity[1] as f32 / 65536.0,
                ]
            });
            let fire_params = FireFrameParams {
                view_proj: vp.to_cols_array_2d(),
                inv_view_proj: inv_vp.to_cols_array_2d(),
                camera_pos: cam_eye,
                time_sec: t_sec,
                viewport_size: (scene_w, scene_h),
                sun_dir: map.light.sun_dir,
                sun_color: map.light.sun_color,
                wind_vel: wind,
            };
            ef.prepare(
                device,
                queue,
                &fire_params,
                &self.scratch_fire_ground_cards,
                &self.scratch_fire_volumes,
                &self.scratch_fire_sparks,
            );
            ef.encode(device, encoder, scene_color, scene_depth);
        }
        if let Some(scaled) = scene_scale {
            scaled.blit(encoder, color);
        }

        let static_draw_count = static_batches.as_ref().map_or(static_specs.len(), Vec::len);
        let draw_count = static_draw_count + dynamic_batches.len() + translucent_batches.len();
        drop(static_batches);
        drop(static_occluder_batches);
        drop(dynamic_batches);
        drop(shadow_dynamic_batches);
        drop(translucent_batches);
        drop(point_shadow_batches);
        self.scratch_point_shadow_specs = point_shadow_specs;
        self.scratch_visible_scenery = visible_scenery;
        self.scratch_shadow_static = shadow_static;
        self.scratch_visible_dynamic = visible_dynamic;
        self.scratch_shadow_dynamic = shadow_dynamic;
        self.scratch_visible_translucent = visible_translucent;
        self.scratch_static_uniforms = static_uniforms;
        self.scratch_static_occluder_uniforms = static_occluder_uniforms;
        self.scratch_dynamic_uniforms = dynamic_uniforms;
        self.scratch_static_batch_specs = static_specs;
        self.scratch_static_occluder_batch_specs = static_occluder_specs;
        self.scratch_dynamic_batch_specs = dynamic_specs;
        self.scratch_shadow_dynamic_batch_specs = shadow_dynamic_specs;
        self.scratch_translucent_batch_specs = translucent_specs;

        self.hud.render_with_replay_hud(
            device,
            queue,
            encoder,
            interface,
            ui,
            ui_filter,
            camera,
            hud_state,
            replay_hud,
            dev_console.map(|(console, cursor)| {
                (
                    console,
                    cursor,
                    crate::dev_console::ConsoleStatus::new(
                        "Myth III",
                        map.mesh.mesh.mesh_id.as_str(),
                    ),
                )
            }),
        );

        draw_count
    }
}
