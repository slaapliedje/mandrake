use mandrake_m3_render::M3ModelUniforms;
use mandrake_m3_render::tree_sway::{ExplosionWaveInput, TreeSwayInstance};
use mandrake_m3_sim::M3SimSnapshot;
use mandrake_view::m3::{
    SkanPoseBlend, m3_model_matrix_angles, m3_model_matrix_ypr, skan_animation_frame_count,
};

use super::super::effects::{DynamicBoneEffect, DynamicEffectOwner};
use super::super::map::M3Map;
use super::super::picking::monster_is_hidden_submerged_enemy;
use super::super::ragdoll::{M3RagdollManager, PendingVisualLpgr, RagdollResolve};
use super::super::skmd::{
    BoneEffectTag, interpolate_monster_transform, interpolate_projectile_transform,
    interpolate_skan_pose, m3_fixed_to_world, skan_anim_clamps, transform_point,
};
use super::*;

pub(super) struct CollectVisibleModelsCtx<'a, 'r> {
    pub(super) device: &'a wgpu::Device,
    pub(super) queue: &'a wgpu::Queue,
    pub(super) map: &'a M3Map,
    pub(super) snapshot: Option<&'a M3SimSnapshot>,
    pub(super) prev_snapshot: Option<&'a M3SimSnapshot>,
    pub(super) alpha: f32,
    pub(super) cam_target: [f32; 3],
    pub(super) cull_radius_sq: f32,
    pub(super) camera_frustum: &'a Frustum,
    pub(super) shadow_frustum: &'a Frustum,
    pub(super) sim_tick: u32,
    pub(super) frame_id: u64,
    pub(super) local_team: i16,
    pub(super) rewound: bool,
    pub(super) static_cache_hit: bool,
    pub(super) ragdolls: Option<&'r mut M3RagdollManager>,
    pub(super) visible_scenery: &'a mut Vec<VisibleModelEntry>,
    pub(super) shadow_static: &'a mut Vec<VisibleModelEntry>,
    pub(super) visible_dynamic: &'a mut Vec<VisibleModelEntry>,
    pub(super) shadow_dynamic: &'a mut Vec<VisibleModelEntry>,
    pub(super) visible_translucent: &'a mut Vec<VisibleModelEntry>,
    pub(super) dynamic_lpgrs: &'a mut Vec<DynamicBoneEffect>,
    pub(super) pending_visual_lpgrs: &'a mut Vec<PendingVisualLpgr>,
}

impl M3GpuScene {
    pub(super) fn sync_scenery_spatial_index(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &M3Map,
        snap: &M3SimSnapshot,
    ) {
        if let Some(prev) = self.scenery_spatial.source_arc.as_ref() {
            if std::sync::Arc::ptr_eq(prev, &snap.scenery) {
                return;
            }
            if prev.len() == snap.scenery.len()
                && prev.iter().zip(snap.scenery.iter()).all(|(a, b)| {
                    let a_dyn = a.sway || (a.animating && a.anim_index.is_some());
                    let b_dyn = b.sway || (b.animating && b.anim_index.is_some());
                    if a_dyn && b_dyn {
                        a.alive == b.alive
                            && a.object_index == b.object_index
                            && a.x == b.x
                            && a.y == b.y
                            && a.z == b.z
                            && a.facing == b.facing
                            && a.pitch == b.pitch
                            && a.roll == b.roll
                            && a.scale == b.scale
                            && a.skmd_tag == b.skmd_tag
                            && a.skmd_part == b.skmd_part
                            && a.sway == b.sway
                            && a.attached_skmds.is_empty() == b.attached_skmds.is_empty()
                    } else {
                        a == b
                    }
                })
            {
                self.scenery_spatial.source_arc = Some(std::sync::Arc::clone(&snap.scenery));
                return;
            }
        }

        if self.scenery_transform_cache.len() != snap.scenery.len() {
            self.scenery_transform_cache
                .resize(snap.scenery.len(), None);
        }
        let mut build_static = std::mem::take(&mut self.scenery_spatial.scratch_build_static);
        let mut build_dynamic = std::mem::take(&mut self.scenery_spatial.scratch_build_dynamic);
        let mut sway_indices = std::mem::take(&mut self.scenery_spatial.sway_indices);
        build_static.clear();
        build_dynamic.clear();
        sway_indices.clear();
        let mut has_held_anim_scenery = false;

        for (scenery_idx, s) in snap.scenery.iter().enumerate() {
            if !s.alive {
                self.tree_sway.remove(&s.object_index);
                self.scenery_transform_cache[scenery_idx] = None;
                continue;
            }
            let Some(skmd_id) = s.skmd_tag else {
                self.scenery_transform_cache[scenery_idx] = None;
                continue;
            };
            let is_dynamic_scenery = s.sway || (s.animating && s.anim_index.is_some());
            if s.sway {
                sway_indices.push(scenery_idx as u32);
            }
            if !is_dynamic_scenery && s.anim_index.is_some() {
                has_held_anim_scenery = true;
            }
            let animated_or_attached = s.anim_index.is_some() || !s.attached_skmds.is_empty();
            let cached_xform = self.scenery_transform_cache[scenery_idx].filter(|c| {
                c.object_index == s.object_index
                    && c.x == s.x
                    && c.y == s.y
                    && c.z == s.z
                    && c.facing == s.facing
                    && c.pitch == s.pitch
                    && c.roll == s.roll
                    && c.scale == s.scale
                    && c.skmd_tag == skmd_id
                    && c.skmd_part == s.skmd_part as i16
                    && c.sway == s.sway
                    && c.animated_or_attached == animated_or_attached
            });
            let spatial_item = if let Some(c) = cached_xform {
                ScenerySpatialItem {
                    index: scenery_idx as u32,
                    world_pos: c.world_pos,
                    bound_center: c.bound_center,
                    bound_radius: c.bound_radius,
                    has_lpgr: c.has_lpgr_attachments,
                }
            } else {
                let world_pos = m3_fixed_to_world(&map.mesh.mesh, s.x, s.y, s.z);
                let Some(skmd_idx) =
                    self.ensure_skmd(&map.archive, skmd_id, "", None, None, device, queue)
                else {
                    self.scenery_transform_cache[scenery_idx] = None;
                    continue;
                };
                if self.skmd_cache[skmd_idx].parts.is_empty() {
                    self.scenery_transform_cache[scenery_idx] = None;
                    if self.skmd_cache[skmd_idx].attachments.is_empty() {
                        continue;
                    }
                    ScenerySpatialItem {
                        index: scenery_idx as u32,
                        world_pos,
                        bound_center: world_pos,
                        bound_radius: 0.0,
                        has_lpgr: true,
                    }
                } else {
                    let part_idx = self.skmd_cache[skmd_idx]
                        .pick_part_index(s.skmd_part as i16, s.object_index);
                    let Some((alpha_tested, has_static_att, has_lpgr_attachments)) =
                        self.skmd_cache[skmd_idx].parts.get(part_idx).map(|p| {
                            (
                                p.gpu.alpha_tested,
                                !p.skmd_attachments.is_empty(),
                                !p.lpgr_attachments.is_empty(),
                            )
                        })
                    else {
                        self.scenery_transform_cache[scenery_idx] = None;
                        continue;
                    };
                    let scale = if s.scale > 0 {
                        f32::from(s.scale) / 256.0
                    } else {
                        1.0
                    };
                    let matrix =
                        m3_model_matrix_angles(world_pos, s.facing, s.pitch, s.roll, scale);
                    let model_u = M3ModelUniforms::from_matrix(matrix);
                    let bounds = self.ensure_part_bounds(skmd_idx, part_idx);
                    let bound_center = transform_point_mat4(&matrix, bounds.center);
                    let bound_radius = if s.sway || s.anim_index.is_some() {
                        bounds.mesh_radius * scale * 1.40 + 1.0
                    } else if has_static_att || !s.attached_skmds.is_empty() {
                        bounds.mesh_radius * scale * 1.25 + 1.5
                    } else {
                        bounds.mesh_radius * scale * 1.05 + 0.5
                    };
                    self.scenery_transform_cache[scenery_idx] = Some(CachedSceneryTransform {
                        object_index: s.object_index,
                        x: s.x,
                        y: s.y,
                        z: s.z,
                        facing: s.facing,
                        pitch: s.pitch,
                        roll: s.roll,
                        scale: s.scale,
                        skmd_tag: skmd_id,
                        skmd_part: s.skmd_part as i16,
                        sway: s.sway,
                        animated_or_attached,
                        skmd_idx,
                        part_idx,
                        alpha_tested,
                        has_lpgr_attachments,
                        world_pos,
                        bound_center,
                        bound_radius,
                        uniforms: model_u,
                    });
                    ScenerySpatialItem {
                        index: scenery_idx as u32,
                        world_pos,
                        bound_center,
                        bound_radius,
                        has_lpgr: has_lpgr_attachments,
                    }
                }
            };
            if is_dynamic_scenery {
                build_dynamic.push(spatial_item);
            } else {
                build_static.push(spatial_item);
            }
        }

        self.scenery_spatial.static_grid.build(&build_static);
        self.scenery_spatial.dynamic_grid.build(&build_dynamic);
        self.scenery_spatial.scratch_build_static = build_static;
        self.scenery_spatial.scratch_build_dynamic = build_dynamic;
        self.scenery_spatial.sway_indices = sway_indices;
        self.scenery_spatial.has_held_anim_scenery = has_held_anim_scenery;
        self.scenery_spatial.static_epoch = self.scenery_spatial.static_epoch.wrapping_add(1);
        self.scenery_spatial.source_arc = Some(std::sync::Arc::clone(&snap.scenery));
    }

    pub(super) fn collect_visible_models(
        &mut self,
        ctx: &mut CollectVisibleModelsCtx<'_, '_>,
    ) -> bool {
        self.dynamic_vertex_buffer.clear();
        self.frame_blended_slices.clear();
        self.scratch_arena_manifest.clear();
        if ctx.rewound {
            self.blended_pose_cache.clear();
            self.uploaded_arena_manifest.clear();
        }

        let mut static_uses_sim_tick = false;
        if ctx.static_cache_hit {
            ctx.dynamic_lpgrs
                .extend_from_slice(&self.cached_placed_lpgrs);
        } else {
            self.cached_placed_lpgrs.clear();
            let lpgr_start = ctx.dynamic_lpgrs.len();
            static_uses_sim_tick |= self.collect_placed_models(ctx);
            self.cached_placed_lpgrs
                .extend_from_slice(&ctx.dynamic_lpgrs[lpgr_start..]);
        }

        if ctx.rewound {
            self.prev_proj_lookup_key = None;
            self.proj_transform_cache.clear();
        }

        if let Some(snap) = ctx.snapshot {
            let interp_prev = if ctx.alpha < 0.9999 {
                ctx.prev_snapshot
            } else {
                None
            };
            let new_sway_tick = self.prepare_snapshot_collect_state(ctx, snap, interp_prev);
            static_uses_sim_tick |=
                self.collect_scenery_models(ctx, snap, interp_prev, new_sway_tick);
            self.collect_monster_models(ctx, snap, interp_prev);
            self.collect_projectile_models(ctx, snap, interp_prev);
            self.collect_ragdoll_visual_props(ctx);
        }
        static_uses_sim_tick
    }

    fn collect_placed_models(&mut self, ctx: &mut CollectVisibleModelsCtx<'_, '_>) -> bool {
        if self.placed_models.is_empty() {
            return false;
        }
        let device = ctx.device;
        let queue = ctx.queue;
        let map = ctx.map;
        let cam_target = ctx.cam_target;
        let cull_radius_sq = ctx.cull_radius_sq;
        let camera_frustum = ctx.camera_frustum;
        let shadow_frustum = ctx.shadow_frustum;
        let sim_tick = ctx.sim_tick;
        let frame_id = ctx.frame_id;
        let visible_scenery: &mut Vec<VisibleModelEntry> = ctx.visible_scenery;
        let shadow_static: &mut Vec<VisibleModelEntry> = ctx.shadow_static;
        let dynamic_lpgrs: &mut Vec<DynamicBoneEffect> = ctx.dynamic_lpgrs;

        let mut uses_sim_tick = false;
        let mut static_attachments = std::mem::take(&mut self.scratch_static_attachments);
        static_attachments.clear();
        for idx in 0..self.placed_models.len() {
            let (
                world_pos,
                skmd_idx,
                part_idx,
                model_matrix,
                anim_index,
                frame_offset,
                animated,
                primary_color,
                secondary_color,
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
                    p.primary_color,
                    p.secondary_color,
                )
            };
            let dx = world_pos[0] - cam_target[0];
            let dz = world_pos[2] - cam_target[2];
            if dx * dx + dz * dz > cull_radius_sq {
                continue;
            }
            let bounds = self.ensure_part_bounds(skmd_idx, part_idx);
            let scale = mat4_max_scale(&model_matrix);
            let bound_center = transform_point_mat4(&model_matrix, bounds.center);
            let bound_radius = bounds.mesh_radius * scale * 1.25 + 1.0;
            let in_camera = camera_frustum.intersects_sphere(bound_center, bound_radius);
            let in_shadow = shadow_frustum.intersects_sphere(bound_center, bound_radius);
            if !in_camera && !in_shadow {
                continue;
            }
            uses_sim_tick |= animated;
            let frame = if animated {
                sim_tick as usize + frame_offset
            } else {
                0
            };
            let (key, hit) = self.skmd_cache[skmd_idx].ensure_pose_quantized(
                device,
                &self.m3_model_renderer,
                part_idx,
                anim_index,
                frame as f32,
                false,
                frame_id,
                &mut self.scratch_verts,
                &mut self.scratch_bones,
                &mut self.scratch_skan_world,
                &mut self.scratch_qv,
            );
            if hit {
                self.pose_cache_hits = self.pose_cache_hits.wrapping_add(1);
            } else {
                self.pose_cache_misses = self.pose_cache_misses.wrapping_add(1);
            }
            if let Some(part) = self.skmd_cache[skmd_idx].parts.get(part_idx) {
                let entry = VisibleModelEntry {
                    skmd_idx,
                    part_idx,
                    pose_ref: PoseBufferRef::Cached(key),
                    alpha_tested: part.gpu.alpha_tested,
                    uniforms: M3ModelUniforms::from_matrix(model_matrix),
                    shadow_anchor: None,
                };
                if in_camera {
                    visible_scenery.push(entry);
                }
                if in_shadow {
                    shadow_static.push(entry);
                }
                if !part.skmd_attachments.is_empty() {
                    static_attachments.push((
                        skmd_idx,
                        part_idx,
                        key,
                        model_matrix,
                        primary_color,
                        secondary_color,
                        idx,
                        in_camera,
                        in_shadow,
                    ));
                }
            }
        }

        for (skmd_idx, part_idx, pose_key, matrix, pcol, scol, seed, in_camera, in_shadow) in
            static_attachments.drain(..)
        {
            uses_sim_tick |= self.emit_attached_skmds(
                device,
                queue,
                &map.archive,
                DynamicEffectOwner::Placed(seed),
                skmd_idx,
                part_idx,
                PoseBufferRef::Cached(pose_key),
                matrix,
                matrix,
                matrix,
                None,
                pcol,
                scol,
                &[],
                None,
                seed,
                sim_tick,
                0,
                in_camera.then_some(&mut *visible_scenery),
                in_shadow.then_some(&mut *shadow_static),
                None,
                dynamic_lpgrs,
            );
        }
        self.scratch_static_attachments = static_attachments;
        uses_sim_tick
    }

    fn prepare_snapshot_collect_state(
        &mut self,
        ctx: &CollectVisibleModelsCtx<'_, '_>,
        snap: &M3SimSnapshot,
        interp_prev: Option<&M3SimSnapshot>,
    ) -> bool {
        let queue = ctx.queue;
        let map = ctx.map;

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

        let new_blood = if snap.blood_marks.len() > self.painted_blood_marks {
            let s = &snap.blood_marks[self.painted_blood_marks..];
            self.painted_blood_marks = snap.blood_marks.len();
            s
        } else {
            if snap.blood_marks.is_empty() {
                self.painted_blood_marks = 0;
            }
            &[]
        };
        let new_stains = if snap.ground_stains.len() > self.painted_ground_stains {
            let s = &snap.ground_stains[self.painted_ground_stains..];
            self.painted_ground_stains = snap.ground_stains.len();
            s
        } else {
            if snap.ground_stains.is_empty() {
                self.painted_ground_stains = 0;
            }
            &[]
        };
        self.paint_stains(queue, map, new_blood, new_stains);
        self.update_footprints(queue, map, snap);

        if self.last_sway_tick.is_some_and(|prev| snap.tick < prev) {
            self.tree_sway.clear();
            self.explosion_tracker.reset();
            self.last_sway_tick = None;
        }
        let new_sway_tick = self.last_sway_tick != Some(snap.tick);
        if new_sway_tick {
            self.last_sway_tick = Some(snap.tick);
            self.scratch_sway_inputs.clear();
            self.scratch_sway_inputs
                .extend(snap.explosions.iter().map(|e| ExplosionWaveInput {
                    slot_index: e.slot_index,
                    alive: e.alive,
                    origin: e.origin,
                    current_radius: e.current_radius,
                    max_radius: e.max_radius,
                    rate_of_expansion: e.rate_of_expansion,
                    damage_min: e.damage_min,
                    damage_delta: e.damage_delta,
                    velocity_scale: e.velocity_scale,
                    flags: e.flags,
                }));
            self.explosion_tracker
                .advance(&self.scratch_sway_inputs, &mut self.scratch_sway_waves);
        }
        new_sway_tick
    }

    fn collect_scenery_models(
        &mut self,
        ctx: &mut CollectVisibleModelsCtx<'_, '_>,
        snap: &M3SimSnapshot,
        interp_prev: Option<&M3SimSnapshot>,
        new_sway_tick: bool,
    ) -> bool {
        if new_sway_tick && !self.scratch_sway_waves.is_empty() && !self.tree_sway.is_empty() {
            for &scenery_idx_u32 in &self.scenery_spatial.sway_indices {
                let s = &snap.scenery[scenery_idx_u32 as usize];
                if let Some(entry) = self.tree_sway.get_mut(&s.object_index) {
                    for wave in &self.scratch_sway_waves {
                        if let Some(speed) =
                            wave.knockback_for_tree(s.x, s.y, s.z, s.col_radius, s.min_z, s.max_z)
                        {
                            entry.instance.apply_explosion_impulse(
                                [s.x, s.y, s.z],
                                s.min_z,
                                s.max_z,
                                wave.origin,
                                speed,
                            );
                        }
                    }
                }
            }
        }

        let mut query_indices = std::mem::take(&mut self.scenery_spatial.scratch_query_indices);
        let mut static_uses_sim_tick = false;
        let mut entry_lpgrs: Vec<DynamicBoneEffect> = Vec::new();

        if !ctx.static_cache_hit {
            let mut cached_static_lpgrs = std::mem::take(&mut self.cached_static_scenery_lpgrs);
            cached_static_lpgrs.clear();
            self.scenery_spatial.static_grid.query_into(
                ctx.cam_target,
                ctx.cull_radius_sq,
                ctx.camera_frustum,
                ctx.shadow_frustum,
                &mut query_indices,
            );
            for &idx_u32 in &query_indices {
                entry_lpgrs.clear();
                static_uses_sim_tick |= self.collect_scenery_entry(
                    ctx,
                    snap,
                    interp_prev,
                    new_sway_tick,
                    idx_u32 as usize,
                    &mut entry_lpgrs,
                );
                for effect in entry_lpgrs.drain(..) {
                    cached_static_lpgrs.push(OrderedStaticLpgr {
                        scenery_idx: idx_u32,
                        effect,
                    });
                }
            }
            self.cached_static_scenery_lpgrs = cached_static_lpgrs;
        }

        let mut dyn_lpgrs = std::mem::take(&mut self.scratch_dynamic_scenery_lpgrs);
        dyn_lpgrs.clear();
        self.scenery_spatial.dynamic_grid.query_into(
            ctx.cam_target,
            ctx.cull_radius_sq,
            ctx.camera_frustum,
            ctx.shadow_frustum,
            &mut query_indices,
        );
        for &idx_u32 in &query_indices {
            entry_lpgrs.clear();
            self.collect_scenery_entry(
                ctx,
                snap,
                interp_prev,
                new_sway_tick,
                idx_u32 as usize,
                &mut entry_lpgrs,
            );
            for effect in entry_lpgrs.drain(..) {
                dyn_lpgrs.push(OrderedStaticLpgr {
                    scenery_idx: idx_u32,
                    effect,
                });
            }
        }

        if dyn_lpgrs.is_empty() {
            ctx.dynamic_lpgrs
                .extend(self.cached_static_scenery_lpgrs.iter().map(|e| e.effect));
        } else if self.cached_static_scenery_lpgrs.is_empty() {
            ctx.dynamic_lpgrs.extend(dyn_lpgrs.iter().map(|e| e.effect));
        } else {
            let mut si = 0usize;
            let mut di = 0usize;
            while si < self.cached_static_scenery_lpgrs.len() && di < dyn_lpgrs.len() {
                if self.cached_static_scenery_lpgrs[si].scenery_idx <= dyn_lpgrs[di].scenery_idx {
                    ctx.dynamic_lpgrs
                        .push(self.cached_static_scenery_lpgrs[si].effect);
                    si += 1;
                } else {
                    ctx.dynamic_lpgrs.push(dyn_lpgrs[di].effect);
                    di += 1;
                }
            }
            ctx.dynamic_lpgrs.extend(
                self.cached_static_scenery_lpgrs[si..]
                    .iter()
                    .map(|e| e.effect),
            );
            ctx.dynamic_lpgrs
                .extend(dyn_lpgrs[di..].iter().map(|e| e.effect));
        }
        self.scratch_dynamic_scenery_lpgrs = dyn_lpgrs;
        self.scenery_spatial.scratch_query_indices = query_indices;
        static_uses_sim_tick
    }

    fn collect_scenery_entry(
        &mut self,
        ctx: &mut CollectVisibleModelsCtx<'_, '_>,
        snap: &M3SimSnapshot,
        interp_prev: Option<&M3SimSnapshot>,
        new_sway_tick: bool,
        scenery_idx: usize,
        dynamic_lpgrs: &mut Vec<DynamicBoneEffect>,
    ) -> bool {
        let device = ctx.device;
        let queue = ctx.queue;
        let map = ctx.map;
        let alpha = ctx.alpha;
        let cam_target = ctx.cam_target;
        let cull_radius_sq = ctx.cull_radius_sq;
        let camera_frustum = ctx.camera_frustum;
        let shadow_frustum = ctx.shadow_frustum;
        let sim_tick = ctx.sim_tick;
        let frame_id = ctx.frame_id;
        let visible_scenery: &mut Vec<VisibleModelEntry> = ctx.visible_scenery;
        let shadow_static: &mut Vec<VisibleModelEntry> = ctx.shadow_static;
        let visible_dynamic: &mut Vec<VisibleModelEntry> = ctx.visible_dynamic;
        let shadow_dynamic: &mut Vec<VisibleModelEntry> = ctx.shadow_dynamic;

        let s = &snap.scenery[scenery_idx];
        let Some(skmd_id) = s.skmd_tag else {
            return false;
        };
        let animated_or_attached = s.anim_index.is_some() || !s.attached_skmds.is_empty();
        let cached_xform = self.scenery_transform_cache[scenery_idx].filter(|c| {
            c.object_index == s.object_index
                && c.x == s.x
                && c.y == s.y
                && c.z == s.z
                && c.facing == s.facing
                && c.pitch == s.pitch
                && c.roll == s.roll
                && c.scale == s.scale
                && c.skmd_tag == skmd_id
                && c.skmd_part == s.skmd_part as i16
                && c.sway == s.sway
                && c.animated_or_attached == animated_or_attached
        });
        let (skmd_idx, part_idx, alpha_tested, has_lpgr_attachments, model_u, in_camera, in_shadow) =
            if let Some(c) = cached_xform {
                let dx = c.world_pos[0] - cam_target[0];
                let dz = c.world_pos[2] - cam_target[2];
                if dx * dx + dz * dz > cull_radius_sq {
                    return false;
                }
                let in_camera = camera_frustum.intersects_sphere(c.bound_center, c.bound_radius);
                let in_shadow = shadow_frustum.intersects_sphere(c.bound_center, c.bound_radius);
                if !in_camera && !in_shadow && !c.has_lpgr_attachments {
                    return false;
                }
                (
                    c.skmd_idx,
                    c.part_idx,
                    c.alpha_tested,
                    c.has_lpgr_attachments,
                    c.uniforms,
                    in_camera,
                    in_shadow,
                )
            } else {
                let world_pos = m3_fixed_to_world(&map.mesh.mesh, s.x, s.y, s.z);
                let dx = world_pos[0] - cam_target[0];
                let dz = world_pos[2] - cam_target[2];
                if dx * dx + dz * dz > cull_radius_sq {
                    return false;
                }
                let Some(skmd_idx) =
                    self.ensure_skmd(&map.archive, skmd_id, "", None, None, device, queue)
                else {
                    return false;
                };
                if self.skmd_cache[skmd_idx].parts.is_empty() {
                    self.scenery_transform_cache[scenery_idx] = None;
                    if !self.skmd_cache[skmd_idx].attachments.is_empty() {
                        let scale = if s.scale > 0 {
                            f32::from(s.scale) / 256.0
                        } else {
                            1.0
                        };
                        let matrix =
                            m3_model_matrix_angles(world_pos, s.facing, s.pitch, s.roll, scale);
                        for (att_i, att) in self.skmd_cache[skmd_idx].attachments.iter().enumerate()
                        {
                            let pos = transform_point(&matrix, att.local_pos);
                            let phase = (s.object_index as f32) * 1.73 + (att_i as f32) * 0.61;
                            dynamic_lpgrs.push(DynamicBoneEffect {
                                owner: DynamicEffectOwner::Scenery(s.object_index),
                                slot: att_i,
                                render_world_pos: pos,
                                sim_world_pos: pos,
                                spawn_prev_world_pos: None,
                                world_vel: None,
                                tag: att.tag,
                                phase,
                                owner_color: None,
                            });
                        }
                    }
                    return false;
                }
                let part_idx =
                    self.skmd_cache[skmd_idx].pick_part_index(s.skmd_part as i16, s.object_index);
                let Some((alpha_tested, has_static_att, has_lpgr_attachments)) =
                    self.skmd_cache[skmd_idx].parts.get(part_idx).map(|p| {
                        (
                            p.gpu.alpha_tested,
                            !p.skmd_attachments.is_empty(),
                            !p.lpgr_attachments.is_empty(),
                        )
                    })
                else {
                    return false;
                };
                let scale = if s.scale > 0 {
                    f32::from(s.scale) / 256.0
                } else {
                    1.0
                };
                let matrix = m3_model_matrix_angles(world_pos, s.facing, s.pitch, s.roll, scale);
                let model_u = M3ModelUniforms::from_matrix(matrix);
                let bounds = self.ensure_part_bounds(skmd_idx, part_idx);
                let bound_center = transform_point_mat4(&matrix, bounds.center);
                let bound_radius = if s.sway || s.anim_index.is_some() {
                    bounds.mesh_radius * scale * 1.40 + 1.0
                } else if has_static_att || !s.attached_skmds.is_empty() {
                    bounds.mesh_radius * scale * 1.25 + 1.5
                } else {
                    bounds.mesh_radius * scale * 1.05 + 0.5
                };
                self.scenery_transform_cache[scenery_idx] = Some(CachedSceneryTransform {
                    object_index: s.object_index,
                    x: s.x,
                    y: s.y,
                    z: s.z,
                    facing: s.facing,
                    pitch: s.pitch,
                    roll: s.roll,
                    scale: s.scale,
                    skmd_tag: skmd_id,
                    skmd_part: s.skmd_part as i16,
                    sway: s.sway,
                    animated_or_attached,
                    skmd_idx,
                    part_idx,
                    alpha_tested,
                    has_lpgr_attachments,
                    world_pos,
                    bound_center,
                    bound_radius,
                    uniforms: model_u,
                });
                let in_camera = camera_frustum.intersects_sphere(bound_center, bound_radius);
                let in_shadow = shadow_frustum.intersects_sphere(bound_center, bound_radius);
                if !in_camera && !in_shadow && !has_lpgr_attachments {
                    return false;
                }
                (
                    skmd_idx,
                    part_idx,
                    alpha_tested,
                    has_lpgr_attachments,
                    model_u,
                    in_camera,
                    in_shadow,
                )
            };
        let matrix = model_u.model_matrix;
        if !in_camera && !in_shadow {
            if has_lpgr_attachments {
                let clamp = s.anim_clamped
                    || s.anim_index.is_some_and(|a| {
                        skan_anim_clamps(self.skmd_cache[skmd_idx].skan.as_deref(), a)
                    });
                let pose_ref = PoseBufferRef::Cached(self.ensure_cached_pose(
                    device,
                    skmd_idx,
                    part_idx,
                    s.anim_index.map(usize::from),
                    f32::from(s.frame_index) + s.frame_frac,
                    clamp,
                    frame_id,
                ));
                self.collect_part_lpgrs(
                    DynamicEffectOwner::Scenery(s.object_index),
                    0,
                    skmd_idx,
                    part_idx,
                    pose_ref,
                    matrix,
                    matrix,
                    None,
                    s.object_index,
                    None,
                    dynamic_lpgrs,
                );
            }
            return false;
        }
        let pose_ref = if s.sway
            && self.skmd_cache[skmd_idx]
                .parts
                .get(part_idx)
                .and_then(|p| p.sway_mesh.as_ref())
                .is_some()
        {
            let part = &self.skmd_cache[skmd_idx].parts[part_idx];
            let sway_mesh = part.sway_mesh.as_ref().unwrap();
            let need_attachments = !s.attached_skmds.is_empty()
                || !part.skmd_attachments.is_empty()
                || !part.lpgr_attachments.is_empty();
            let was_new = self.tree_sway.get(&s.object_index).is_none_or(|e| {
                e.skmd_idx != skmd_idx
                    || e.part_idx != part_idx
                    || e.x != s.x
                    || e.y != s.y
                    || e.z != s.z
                    || e.facing != s.facing
            });
            if was_new {
                self.tree_sway.insert(
                    s.object_index,
                    CachedTreeSway {
                        skmd_idx,
                        part_idx,
                        x: s.x,
                        y: s.y,
                        z: s.z,
                        facing: s.facing,
                        instance: TreeSwayInstance::new(sway_mesh, s.x, s.y, s.z, s.facing),
                        cached_verts: Vec::new(),
                        cached_bones: Vec::new(),
                        cached_tick: None,
                        cached_q_alpha: u8::MAX,
                        version: 0,
                    },
                );
            }
            let entry = self.tree_sway.get_mut(&s.object_index).unwrap();
            if was_new && new_sway_tick && !self.scratch_sway_waves.is_empty() {
                for wave in &self.scratch_sway_waves {
                    if let Some(speed) =
                        wave.knockback_for_tree(s.x, s.y, s.z, s.col_radius, s.min_z, s.max_z)
                    {
                        entry.instance.apply_explosion_impulse(
                            [s.x, s.y, s.z],
                            s.min_z,
                            s.max_z,
                            wave.origin,
                            speed,
                        );
                    }
                }
            }
            if entry.instance.last_stepped_tick() != Some(snap.tick) {
                entry
                    .instance
                    .step(sway_mesh, snap.tick, snap.wind_velocity);
            }
            let q_alpha_4 = if entry.instance.has_blast() {
                (alpha * 4.0).round() as u8
            } else if entry.instance.max_bone_delta() > TREE_SWAY_BONE_EPS {
                ((alpha * 2.0).round() as u8) * 2
            } else {
                4
            };
            if entry.cached_tick == Some(snap.tick)
                && entry.cached_q_alpha == q_alpha_4
                && !entry.cached_verts.is_empty()
            {
                self.tree_sway_cache_hits = self.tree_sway_cache_hits.wrapping_add(1);
                if need_attachments {
                    self.scratch_bones.clear();
                    self.scratch_bones.extend_from_slice(&entry.cached_bones);
                }
            } else {
                entry
                    .instance
                    .interpolated_bones(f32::from(q_alpha_4) * 0.25, &mut self.scratch_bones);
                let unchanged = !entry.cached_verts.is_empty()
                    && bones_within_eps(
                        &entry.cached_bones,
                        &self.scratch_bones,
                        TREE_SWAY_BONE_EPS,
                    );
                if unchanged {
                    self.tree_sway_cache_hits = self.tree_sway_cache_hits.wrapping_add(1);
                } else {
                    self.tree_sway_cache_misses = self.tree_sway_cache_misses.wrapping_add(1);
                    sway_mesh.skin_with_bones(
                        &self.scratch_bones,
                        &mut entry.cached_verts,
                        &mut self.scratch_qv,
                    );
                    entry.cached_bones.clear();
                    entry.cached_bones.extend_from_slice(&self.scratch_bones);
                    self.next_arena_version = self.next_arena_version.wrapping_add(1);
                    entry.version = self.next_arena_version;
                }
                entry.cached_tick = Some(snap.tick);
                entry.cached_q_alpha = q_alpha_4;
            }
            let byte_offset = self
                .dynamic_vertex_buffer
                .push_vertices(&entry.cached_verts);
            self.scratch_arena_manifest
                .push(DynamicArenaEntryId::SwayTree {
                    object_index: s.object_index,
                    version: entry.version,
                });
            PoseBufferRef::DynamicArena(byte_offset)
        } else if let Some(cur_anim) = s.anim_index {
            let prev_s = interp_prev.and_then(|ps| {
                ps.scenery
                    .get(scenery_idx)
                    .filter(|prev| prev.object_index == s.object_index)
                    .or_else(|| {
                        ps.scenery
                            .binary_search_by_key(&s.object_index, |prev| prev.object_index)
                            .ok()
                            .map(|i| &ps.scenery[i])
                    })
            });
            let skan = self.skmd_cache[skmd_idx].skan.as_deref();
            let frame_count = skan.map_or(1, |sk| {
                skan_animation_frame_count(sk, usize::from(cur_anim))
            });
            let clamp = s.anim_clamped || skan_anim_clamps(skan, cur_anim);
            let pose = interpolate_skan_pose(
                prev_s.and_then(|ps| ps.anim_index),
                prev_s.map_or(s.frame_index, |ps| ps.frame_index),
                prev_s.map_or(s.frame_frac, |ps| ps.frame_frac),
                prev_s.and_then(|ps| ps.prev_anim),
                prev_s.map_or(s.blend_weight, |ps| ps.blend_weight),
                cur_anim,
                s.frame_index,
                s.frame_frac,
                s.prev_anim,
                s.prev_frame,
                s.blend_weight,
                clamp,
                frame_count,
                alpha,
            );
            self.skin_or_cache_pose(device, skmd_idx, part_idx, pose, frame_id)
        } else {
            // Original engine renders bind pose when a skeletal model has no active or held animation.
            PoseBufferRef::Cached(
                self.ensure_cached_pose(device, skmd_idx, part_idx, None, 0.0, false, frame_id),
            )
        };
        let entry = VisibleModelEntry {
            skmd_idx,
            part_idx,
            pose_ref,
            alpha_tested,
            uniforms: model_u,
            shadow_anchor: None,
        };
        let is_dynamic_scenery = s.sway || (s.animating && s.anim_index.is_some());
        let (att_main, att_shadow) = if is_dynamic_scenery {
            if in_camera {
                visible_dynamic.push(entry);
            }
            if in_shadow {
                shadow_dynamic.push(entry);
            }
            (
                in_camera.then_some(&mut *visible_dynamic),
                in_shadow.then_some(&mut *shadow_dynamic),
            )
        } else {
            if in_camera {
                visible_scenery.push(entry);
            }
            if in_shadow {
                shadow_static.push(entry);
            }
            (
                in_camera.then_some(&mut *visible_scenery),
                in_shadow.then_some(&mut *shadow_static),
            )
        };

        if has_lpgr_attachments {
            self.collect_part_lpgrs(
                DynamicEffectOwner::Scenery(s.object_index),
                0,
                skmd_idx,
                part_idx,
                pose_ref,
                matrix,
                matrix,
                None,
                s.object_index,
                None,
                dynamic_lpgrs,
            );
        }

        self.emit_attached_skmds(
            device,
            queue,
            &map.archive,
            DynamicEffectOwner::Scenery(s.object_index),
            skmd_idx,
            part_idx,
            pose_ref,
            matrix,
            matrix,
            matrix,
            None,
            None,
            None,
            &s.attached_skmd_parts,
            Some(&s.attached_skmds),
            s.object_index,
            sim_tick,
            0,
            att_main,
            att_shadow,
            None,
            dynamic_lpgrs,
        )
    }

    fn collect_monster_models(
        &mut self,
        ctx: &mut CollectVisibleModelsCtx<'_, '_>,
        snap: &M3SimSnapshot,
        interp_prev: Option<&M3SimSnapshot>,
    ) {
        let device = ctx.device;
        let queue = ctx.queue;
        let map = ctx.map;
        let alpha = ctx.alpha;
        let cam_target = ctx.cam_target;
        let cull_radius_sq = ctx.cull_radius_sq;
        let camera_frustum = ctx.camera_frustum;
        let shadow_frustum = ctx.shadow_frustum;
        let sim_tick = ctx.sim_tick;
        let frame_id = ctx.frame_id;
        let mut ragdolls = ctx.ragdolls.as_deref_mut();
        let local_team = ctx.local_team;
        let visible_dynamic: &mut Vec<VisibleModelEntry> = ctx.visible_dynamic;
        let shadow_dynamic: &mut Vec<VisibleModelEntry> = ctx.shadow_dynamic;
        let dynamic_lpgrs: &mut Vec<DynamicBoneEffect> = ctx.dynamic_lpgrs;

        for m in &snap.monsters {
            if !m.active || monster_is_hidden_submerged_enemy(m, local_team) {
                continue;
            }
            let Some(skmd_id) = m.skmd_tag else {
                continue;
            };
            let prev_m = interp_prev.and_then(|ps| {
                ps.monsters
                    .get(m.monster_index)
                    .filter(|pm| pm.monster_id == m.monster_id && pm.object_index == m.object_index)
            });
            let (world_pos, yaw) = interpolate_monster_transform(&map.mesh.mesh, prev_m, m, alpha);
            let dx = world_pos[0] - cam_target[0];
            let dz = world_pos[2] - cam_target[2];
            if dx * dx + dz * dz > cull_radius_sq {
                continue;
            }
            const COARSE_MONSTER_RADIUS: f32 = 12.0;
            let coarse_in_cam = camera_frustum.intersects_sphere(world_pos, COARSE_MONSTER_RADIUS);
            let coarse_in_shadow =
                shadow_frustum.intersects_sphere(world_pos, COARSE_MONSTER_RADIUS);
            if !coarse_in_cam && !coarse_in_shadow {
                continue;
            }
            let (pcol, scol) =
                self.resolve_unit_team_colors(&map.archive, Some(m.unit_tag), m.team_colors);
            let Some(skmd_idx) =
                self.ensure_skmd(&map.archive, skmd_id, "idle", pcol, scol, device, queue)
            else {
                continue;
            };
            let scale = if m.scale > 0 {
                f32::from(m.scale) / 256.0
            } else {
                1.0
            };
            let part_idx =
                self.skmd_cache[skmd_idx].pick_part_index(m.skmd_part as i16, m.monster_index);
            let bounds = self.ensure_part_bounds(skmd_idx, part_idx);
            let bound_center = [
                world_pos[0],
                world_pos[1] + bounds.center[1] * scale,
                world_pos[2],
            ];
            let horiz_off = bounds.center[0].hypot(bounds.center[2]) * scale;
            let bound_radius = ((bounds.mesh_radius * scale + horiz_off) * 1.5 + 1.5).max(2.5);
            let in_camera =
                coarse_in_cam && camera_frustum.intersects_sphere(bound_center, bound_radius);
            let in_shadow =
                coarse_in_shadow && shadow_frustum.intersects_sphere(bound_center, bound_radius);
            if !in_camera && !in_shadow {
                continue;
            }
            let mut matrix = m3_model_matrix_ypr(world_pos, yaw, 0.0, 0.0, scale);
            let unchanged_from_prev = prev_m.is_none()
                || alpha >= 0.9999
                || prev_m.is_some_and(|pm| {
                    pm.x == m.x && pm.y == m.y && pm.z == m.z && pm.facing == m.facing
                });
            let (sim_world_pos, mut sim_matrix) = if unchanged_from_prev {
                (world_pos, matrix)
            } else {
                let (sp, sy) = interpolate_monster_transform(&map.mesh.mesh, None, m, 1.0);
                (sp, m3_model_matrix_ypr(sp, sy, 0.0, 0.0, scale))
            };
            let mut suppress_attachments = false;
            let mut ragdoll_hidden = false;
            let ragdoll_skinned = if let Some(rm) = ragdolls.as_deref_mut()
                && let Some(part) = self.skmd_cache[skmd_idx].parts.get(part_idx)
            {
                let skan = self.skmd_cache[skmd_idx].skan.as_deref();
                let default_anim = self.skmd_cache[skmd_idx].default_anim;
                let default_frame_count = self.skmd_cache[skmd_idx].default_frame_count;
                let scratch_skan_world = &mut self.scratch_skan_world;
                match rm.resolve_monster_bones(
                    m.monster_index,
                    m.skelmodel_id,
                    skmd_id,
                    part_idx,
                    &part.prepared,
                    |out_live| {
                        let live_pose = if let Some(cur_anim) = m.anim_index {
                            let frame_count = skan.map_or(1, |s| {
                                skan_animation_frame_count(s, usize::from(cur_anim))
                            });
                            let clamp = skan_anim_clamps(skan, cur_anim);
                            interpolate_skan_pose(
                                prev_m.and_then(|pm| pm.anim_index),
                                prev_m.map_or(m.frame_index, |pm| pm.frame_index),
                                prev_m.map_or(m.frame_frac, |pm| pm.frame_frac),
                                prev_m.and_then(|pm| pm.prev_anim),
                                prev_m.map_or(m.blend_weight, |pm| pm.blend_weight),
                                cur_anim,
                                m.frame_index,
                                m.frame_frac,
                                m.prev_anim,
                                m.prev_frame,
                                m.blend_weight,
                                clamp,
                                frame_count,
                                alpha,
                            )
                        } else {
                            let frame_index = sim_tick as usize
                                + (m.monster_index.wrapping_mul(17) % default_frame_count.max(1));
                            SkanPoseBlend::integer(default_anim, frame_index, false)
                        };
                        part.prepared.evaluate_bones_zup_blended_into(
                            skan,
                            Some(part.skan_bone_map.as_ref()),
                            live_pose,
                            scratch_skan_world,
                            out_live,
                        );
                    },
                    &mut self.scratch_bones,
                ) {
                    RagdollResolve::Hidden => {
                        ragdoll_hidden = true;
                        false
                    }
                    RagdollResolve::Pose {
                        matrix_override,
                        suppress_attachments: sup,
                    } => {
                        suppress_attachments = sup;
                        if let Some(ragdoll_matrix) = matrix_override {
                            matrix = ragdoll_matrix;
                            sim_matrix = ragdoll_matrix;
                        }
                        part.prepared.skin_from_bones_zup_into(
                            &self.scratch_bones,
                            &mut self.scratch_verts,
                            &mut self.scratch_qv,
                        );
                        true
                    }
                    RagdollResolve::Unmanaged => false,
                }
            } else {
                false
            };
            if ragdoll_hidden {
                continue;
            }
            let ragdoll_pose_ref = ragdoll_skinned.then(|| self.push_ragdoll_verts());
            let model_u = M3ModelUniforms::from_matrix(matrix);

            let pose_ref = if let Some(pose_ref) = ragdoll_pose_ref {
                pose_ref
            } else if let Some(cur_anim) = m.anim_index {
                let skan = self.skmd_cache[skmd_idx].skan.as_deref();
                let frame_count =
                    skan.map_or(1, |s| skan_animation_frame_count(s, usize::from(cur_anim)));
                let clamp = skan_anim_clamps(skan, cur_anim);
                let pose = interpolate_skan_pose(
                    prev_m.and_then(|pm| pm.anim_index),
                    prev_m.map_or(m.frame_index, |pm| pm.frame_index),
                    prev_m.map_or(m.frame_frac, |pm| pm.frame_frac),
                    prev_m.and_then(|pm| pm.prev_anim),
                    prev_m.map_or(m.blend_weight, |pm| pm.blend_weight),
                    cur_anim,
                    m.frame_index,
                    m.frame_frac,
                    m.prev_anim,
                    m.prev_frame,
                    m.blend_weight,
                    clamp,
                    frame_count,
                    alpha,
                );
                self.skin_or_cache_pose(device, skmd_idx, part_idx, pose, frame_id)
            } else {
                let default_anim = self.skmd_cache[skmd_idx].default_anim;
                let default_frame_count = self.skmd_cache[skmd_idx].default_frame_count;
                let frame_index = sim_tick as usize
                    + (m.monster_index.wrapping_mul(17) % default_frame_count.max(1));
                PoseBufferRef::Cached(self.ensure_cached_pose(
                    device,
                    skmd_idx,
                    part_idx,
                    Some(default_anim),
                    frame_index as f32,
                    false,
                    frame_id,
                ))
            };
            let monster_shadow_anchor = Some(ShadowPerturbAnchor {
                eval_pos: world_pos,
                ground_y: world_pos[1],
            });
            if let Some(alpha_tested) = self.skmd_cache[skmd_idx]
                .parts
                .get(part_idx)
                .map(|p| p.gpu.alpha_tested)
            {
                let entry = VisibleModelEntry {
                    skmd_idx,
                    part_idx,
                    pose_ref,
                    alpha_tested,
                    uniforms: model_u,
                    shadow_anchor: monster_shadow_anchor,
                };
                if in_camera {
                    visible_dynamic.push(entry);
                }
                if in_shadow {
                    shadow_dynamic.push(entry);
                }
            }

            let owner = if m.skelmodel_id != 0 {
                DynamicEffectOwner::SkelModel(m.skelmodel_id)
            } else {
                DynamicEffectOwner::Monster(m.monster_id)
            };
            let effect_seed = if m.skelmodel_id != 0 {
                m.skelmodel_id as usize
            } else {
                m.monster_index
            };
            self.collect_part_lpgrs(
                owner,
                0,
                skmd_idx,
                part_idx,
                pose_ref,
                matrix,
                sim_matrix,
                None,
                effect_seed,
                pcol,
                dynamic_lpgrs,
            );
            if m.alive
                && let Some(lpgr_tag) = self.resolve_mons_ambient_lpgr(&map.archive, m.mons_tag)
            {
                dynamic_lpgrs.push(DynamicBoneEffect {
                    owner,
                    slot: 0x1000,
                    render_world_pos: world_pos,
                    sim_world_pos,
                    spawn_prev_world_pos: None,
                    world_vel: None,
                    tag: BoneEffectTag::Lpgr(lpgr_tag),
                    phase: (effect_seed as f32) * 1.73 + 0.37,
                    owner_color: pcol,
                });
            }

            if !suppress_attachments {
                self.emit_attached_skmds(
                    device,
                    queue,
                    &map.archive,
                    owner,
                    skmd_idx,
                    part_idx,
                    pose_ref,
                    matrix,
                    matrix,
                    sim_matrix,
                    None,
                    pcol,
                    scol,
                    &m.attached_skmd_parts,
                    Some(&m.attached_skmds),
                    effect_seed,
                    sim_tick,
                    0,
                    in_camera.then_some(&mut *visible_dynamic),
                    in_shadow.then_some(&mut *shadow_dynamic),
                    monster_shadow_anchor,
                    dynamic_lpgrs,
                );
            }
        }
    }

    fn collect_projectile_models(
        &mut self,
        ctx: &mut CollectVisibleModelsCtx<'_, '_>,
        snap: &M3SimSnapshot,
        interp_prev: Option<&M3SimSnapshot>,
    ) {
        let device = ctx.device;
        let queue = ctx.queue;
        let map = ctx.map;
        let alpha = ctx.alpha;
        let cam_target = ctx.cam_target;
        let cull_radius_sq = ctx.cull_radius_sq;
        let camera_frustum = ctx.camera_frustum;
        let shadow_frustum = ctx.shadow_frustum;
        let sim_tick = ctx.sim_tick;
        let frame_id = ctx.frame_id;
        let mut ragdolls = ctx.ragdolls.as_deref_mut();
        let visible_dynamic: &mut Vec<VisibleModelEntry> = ctx.visible_dynamic;
        let shadow_dynamic: &mut Vec<VisibleModelEntry> = ctx.shadow_dynamic;
        let visible_translucent: &mut Vec<VisibleModelEntry> = ctx.visible_translucent;
        let dynamic_lpgrs: &mut Vec<DynamicBoneEffect> = ctx.dynamic_lpgrs;

        for (proj_idx, p) in snap.projectiles.iter().enumerate() {
            let Some(skmd_id) = p.skmd_tag else {
                continue;
            };
            let resting_unshaded = p.vx == 0 && p.vy == 0 && p.vz == 0 && p.fade_counter < 0;
            let cached_proj = if resting_unshaded {
                self.proj_transform_cache
                    .get(p.object_index)
                    .copied()
                    .flatten()
                    .filter(|c| {
                        c.object_generation == p.object_generation
                            && c.x == p.x
                            && c.y == p.y
                            && c.z == p.z
                            && c.facing == p.facing
                            && c.pitch == p.pitch
                            && c.roll == p.roll
                            && c.scale == p.scale
                            && c.skmd_tag == skmd_id
                            && c.skmd_part == p.skmd_part
                            && c.unit_tag == p.unit_tag
                            && c.team_colors == p.team_colors
                            && c.skelmodel_id == p.skelmodel_id
                            && (snap.tick > c.stable_tick || alpha >= 0.9999)
                    })
            } else {
                None
            };

            let (
                world_pos,
                scale,
                fade_alpha,
                fade_t,
                pcol,
                scol,
                skmd_idx,
                part_idx,
                effect_seed,
                in_camera,
                in_shadow,
                alpha_tested_opt,
                has_lpgr_attachments,
                has_skmd_attachments,
                base_matrix,
                sim_base_matrix,
                spawn_prev_delta,
                xform,
                prev_p,
            ) = if let Some(c) = cached_proj {
                let dx = c.world_pos[0] - cam_target[0];
                let dz = c.world_pos[2] - cam_target[2];
                if dx * dx + dz * dz > cull_radius_sq {
                    continue;
                }
                let bound_radius = c.bound_radius + if ragdolls.is_some() { 1.5 } else { 0.0 };
                let in_camera = camera_frustum.intersects_sphere(c.world_pos, bound_radius);
                let in_shadow =
                    c.casts_shadow && shadow_frustum.intersects_sphere(c.world_pos, bound_radius);
                if !in_camera && !in_shadow {
                    continue;
                }
                let effect_seed = if p.skelmodel_id != 0 {
                    p.skelmodel_id as usize
                } else {
                    proj_idx
                };
                (
                    c.world_pos,
                    c.scale_f,
                    1.0f32,
                    0.0f32,
                    c.primary_color,
                    c.secondary_color,
                    c.skmd_idx,
                    c.part_idx,
                    effect_seed,
                    in_camera,
                    in_shadow,
                    Some(c.alpha_tested),
                    c.has_lpgr_attachments,
                    c.has_skmd_attachments,
                    c.uniforms.model_matrix,
                    c.uniforms.model_matrix,
                    None,
                    super::super::skmd::ProjectileTransform {
                        pos: c.world_pos,
                        yaw: c.yaw,
                        pitch: c.pitch_rad,
                        roll: c.roll_rad,
                    },
                    Some(p),
                )
            } else {
                let prev_p = interp_prev.and_then(|ps| {
                    let &pi = self.prev_proj_lookup.get(&p.object_index)?;
                    ps.projectiles.get(pi).filter(|pp| {
                        pp.proj_tag == p.proj_tag && pp.object_generation == p.object_generation
                    })
                });
                let xform = interpolate_projectile_transform(&map.mesh.mesh, prev_p, p, alpha);
                let mut world_pos = xform.pos;
                let base_scale = if p.scale > 0 {
                    f32::from(p.scale) / 256.0
                } else {
                    1.0
                };
                let mut scale = base_scale;
                let mut fade_alpha = 1.0f32;
                let mut fade_t = 0.0f32;
                if p.fade_counter >= 0 {
                    let prev_fade = prev_p
                        .filter(|pp| pp.fade_counter >= 0)
                        .map_or(f32::from(p.fade_counter), |pp| f32::from(pp.fade_counter));
                    let fade_f = prev_fade + (f32::from(p.fade_counter) - prev_fade) * alpha;
                    fade_t = (fade_f * 0.025).clamp(0.0, 1.0);
                    let remain = 1.0 - fade_t;
                    scale *= remain;
                    fade_alpha = remain;
                    if let Some(tp) = snap.tain_pos {
                        let tain_world = m3_fixed_to_world(&map.mesh.mesh, tp[0], tp[1], tp[2]);
                        world_pos[0] += (tain_world[0] - world_pos[0]) * fade_t;
                        world_pos[1] += (tain_world[1] - world_pos[1]) * fade_t;
                        world_pos[2] += (tain_world[2] - world_pos[2]) * fade_t;
                    }
                }
                let dx = world_pos[0] - cam_target[0];
                let dz = world_pos[2] - cam_target[2];
                if dx * dx + dz * dz > cull_radius_sq {
                    continue;
                }
                const COARSE_PROJ_RADIUS: f32 = 8.0;
                let coarse_in_cam = camera_frustum.intersects_sphere(world_pos, COARSE_PROJ_RADIUS);
                let coarse_in_shadow =
                    shadow_frustum.intersects_sphere(world_pos, COARSE_PROJ_RADIUS);
                if !coarse_in_cam && !coarse_in_shadow {
                    continue;
                }
                let (pcol, scol) =
                    self.resolve_unit_team_colors(&map.archive, p.unit_tag, p.team_colors);
                let Some(skmd_idx) =
                    self.ensure_skmd(&map.archive, skmd_id, "", pcol, scol, device, queue)
                else {
                    continue;
                };
                let effect_seed = if p.skelmodel_id != 0 {
                    p.skelmodel_id as usize
                } else {
                    proj_idx
                };
                let part_idx =
                    self.skmd_cache[skmd_idx].pick_part_index(p.skmd_part as i16, effect_seed);
                let bounds = self.ensure_part_bounds(skmd_idx, part_idx);
                let world_mesh_radius = bounds.mesh_radius * scale;
                let base_bound_radius = bounds.origin_radius * scale + 0.5;
                let bound_radius = base_bound_radius + if ragdolls.is_some() { 1.5 } else { 0.0 };
                let in_camera =
                    coarse_in_cam && camera_frustum.intersects_sphere(world_pos, bound_radius);
                let casts_shadow = projectile_casts_shadow(p, world_mesh_radius, fade_alpha);
                let in_shadow = casts_shadow
                    && coarse_in_shadow
                    && shadow_frustum.intersects_sphere(world_pos, bound_radius);
                if !in_camera && !in_shadow {
                    continue;
                }
                let (alpha_tested_opt, has_lpgr_attachments, has_skmd_attachments) = self
                    .skmd_cache[skmd_idx]
                    .parts
                    .get(part_idx)
                    .map_or((None, false, false), |part| {
                        (
                            Some(part.gpu.alpha_tested),
                            !part.lpgr_attachments.is_empty(),
                            !part.skmd_attachments.is_empty(),
                        )
                    });
                let base_matrix =
                    m3_model_matrix_ypr(world_pos, xform.yaw, xform.pitch, xform.roll, scale);
                let stationary_uninterpolated = p.fade_counter < 0
                    && (alpha >= 0.9999
                        || (prev_p.is_none() && p.vx == 0 && p.vy == 0 && p.vz == 0)
                        || prev_p.is_some_and(|pp| {
                            pp.x == p.x
                                && pp.y == p.y
                                && pp.z == p.z
                                && pp.facing == p.facing
                                && pp.pitch == p.pitch
                                && pp.roll == p.roll
                        }));
                let (sim_world_pos, sim_base_matrix) = if stationary_uninterpolated {
                    (world_pos, base_matrix)
                } else {
                    let sim_xform = interpolate_projectile_transform(&map.mesh.mesh, None, p, 1.0);
                    let mut sim_world_pos = sim_xform.pos;
                    let mut sim_scale = base_scale;
                    if p.fade_counter >= 0 {
                        let sim_fade_t = (f32::from(p.fade_counter) * 0.025).clamp(0.0, 1.0);
                        sim_scale *= 1.0 - sim_fade_t;
                        if let Some(tp) = snap.tain_pos {
                            let tain_world = m3_fixed_to_world(&map.mesh.mesh, tp[0], tp[1], tp[2]);
                            sim_world_pos[0] += (tain_world[0] - sim_world_pos[0]) * sim_fade_t;
                            sim_world_pos[1] += (tain_world[1] - sim_world_pos[1]) * sim_fade_t;
                            sim_world_pos[2] += (tain_world[2] - sim_world_pos[2]) * sim_fade_t;
                        }
                    }
                    (
                        sim_world_pos,
                        m3_model_matrix_ypr(
                            sim_world_pos,
                            sim_xform.yaw,
                            sim_xform.pitch,
                            sim_xform.roll,
                            sim_scale,
                        ),
                    )
                };
                let spawn_prev_delta = if prev_p.is_none()
                    && p.fade_counter < 0
                    && (p.vx != 0 || p.vy != 0 || p.vz != 0)
                {
                    let p0 = interpolate_projectile_transform(&map.mesh.mesh, None, p, 0.0).pos;
                    Some([
                        sim_world_pos[0] - p0[0],
                        sim_world_pos[1] - p0[1],
                        sim_world_pos[2] - p0[2],
                    ])
                } else {
                    None
                };
                if resting_unshaded
                    && let Some(alpha_tested) = alpha_tested_opt
                    && prev_p.is_none_or(|pp| {
                        pp.x == p.x
                            && pp.y == p.y
                            && pp.z == p.z
                            && pp.facing == p.facing
                            && pp.pitch == p.pitch
                            && pp.roll == p.roll
                    })
                {
                    if self.proj_transform_cache.len() <= p.object_index {
                        self.proj_transform_cache.resize(p.object_index + 1, None);
                    }
                    self.proj_transform_cache[p.object_index] = Some(CachedProjectileTransform {
                        object_generation: p.object_generation,
                        x: p.x,
                        y: p.y,
                        z: p.z,
                        facing: p.facing,
                        pitch: p.pitch,
                        roll: p.roll,
                        scale: p.scale,
                        skmd_tag: skmd_id,
                        skmd_part: p.skmd_part,
                        unit_tag: p.unit_tag,
                        team_colors: p.team_colors,
                        skelmodel_id: p.skelmodel_id,
                        stable_tick: snap.tick,
                        skmd_idx,
                        part_idx,
                        alpha_tested,
                        has_lpgr_attachments,
                        has_skmd_attachments,
                        world_pos,
                        yaw: xform.yaw,
                        pitch_rad: xform.pitch,
                        roll_rad: xform.roll,
                        scale_f: scale,
                        bound_radius: base_bound_radius,
                        casts_shadow,
                        uniforms: M3ModelUniforms::from_matrix(base_matrix),
                        primary_color: pcol,
                        secondary_color: scol,
                    });
                }
                (
                    world_pos,
                    scale,
                    fade_alpha,
                    fade_t,
                    pcol,
                    scol,
                    skmd_idx,
                    part_idx,
                    effect_seed,
                    in_camera,
                    in_shadow,
                    alpha_tested_opt,
                    has_lpgr_attachments,
                    has_skmd_attachments,
                    base_matrix,
                    sim_base_matrix,
                    spawn_prev_delta,
                    xform,
                    prev_p,
                )
            };
            let _ = world_pos;
            let mut matrix_override_opt: Option<[[f32; 4]; 4]> = None;
            let mut suppress_attachments = false;
            let mut ragdoll_hidden = false;
            let ragdoll_skinned = if let Some(rm) = ragdolls.as_deref_mut()
                && let Some(part) = self.skmd_cache[skmd_idx].parts.get(part_idx)
            {
                match rm.resolve_projectile_bones(
                    (p.object_index, p.object_generation),
                    skmd_id,
                    part_idx,
                    &part.prepared,
                    &mut self.scratch_bones,
                ) {
                    RagdollResolve::Hidden => {
                        ragdoll_hidden = true;
                        false
                    }
                    RagdollResolve::Pose {
                        matrix_override,
                        suppress_attachments: sup,
                    } => {
                        suppress_attachments = sup;
                        if let Some(mut ragdoll_matrix) = matrix_override {
                            if p.fade_counter >= 0 {
                                for col in ragdoll_matrix.iter_mut().take(3) {
                                    for entry in col.iter_mut().take(3) {
                                        *entry *= fade_alpha;
                                    }
                                }
                                if let Some(tp) = snap.tain_pos {
                                    let tain_world =
                                        m3_fixed_to_world(&map.mesh.mesh, tp[0], tp[1], tp[2]);
                                    for axis in 0..3 {
                                        ragdoll_matrix[3][axis] +=
                                            (tain_world[axis] - ragdoll_matrix[3][axis]) * fade_t;
                                    }
                                }
                            }
                            matrix_override_opt = Some(ragdoll_matrix);
                        }
                        part.prepared.skin_from_bones_zup_into(
                            &self.scratch_bones,
                            &mut self.scratch_verts,
                            &mut self.scratch_qv,
                        );
                        true
                    }
                    RagdollResolve::Unmanaged => {
                        if p.fade_counter < 0
                            && let Some((_smoothed_pos, smoothed_mat)) = rm
                                .resolve_sim_projectile_matrix_opt(
                                    &map.archive,
                                    &map.mesh,
                                    prev_p,
                                    p,
                                    &xform,
                                    alpha,
                                    scale,
                                )
                        {
                            matrix_override_opt = Some(smoothed_mat);
                        }
                        false
                    }
                }
            } else {
                false
            };
            if ragdoll_hidden {
                continue;
            }
            let matrix = matrix_override_opt.unwrap_or(base_matrix);
            let sim_matrix = matrix_override_opt.unwrap_or(sim_base_matrix);
            let lpgr_spawn_prev_delta = if matrix_override_opt.is_some() {
                None
            } else {
                spawn_prev_delta
            };
            let ragdoll_pose_ref = ragdoll_skinned.then(|| self.push_ragdoll_verts());
            let mut model_u = M3ModelUniforms::from_matrix(matrix);
            model_u.tint[3] = fade_alpha;
            let pose_ref = if let Some(pose_ref) = ragdoll_pose_ref {
                pose_ref
            } else if let Some(cur_anim) = p.anim_index {
                let skan = self.skmd_cache[skmd_idx].skan.as_deref();
                let frame_count =
                    skan.map_or(1, |s| skan_animation_frame_count(s, usize::from(cur_anim)));
                let clamp = p.anim_clamped || skan_anim_clamps(skan, cur_anim);
                let pose = interpolate_skan_pose(
                    prev_p.and_then(|pp| pp.anim_index),
                    prev_p.map_or(p.frame_index, |pp| pp.frame_index),
                    prev_p.map_or(p.frame_frac, |pp| pp.frame_frac),
                    prev_p.and_then(|pp| pp.prev_anim),
                    prev_p.map_or(p.blend_weight, |pp| pp.blend_weight),
                    cur_anim,
                    p.frame_index,
                    p.frame_frac,
                    p.prev_anim,
                    p.prev_frame,
                    p.blend_weight,
                    clamp,
                    frame_count,
                    alpha,
                );
                self.skin_or_cache_pose(device, skmd_idx, part_idx, pose, frame_id)
            } else {
                let default_anim = self.skmd_cache[skmd_idx].default_anim;
                let default_frame_count = self.skmd_cache[skmd_idx].default_frame_count;
                let frame = if default_frame_count > 1 {
                    sim_tick as usize + proj_idx * 7
                } else {
                    0
                };
                PoseBufferRef::Cached(self.ensure_cached_pose(
                    device,
                    skmd_idx,
                    part_idx,
                    Some(default_anim),
                    frame as f32,
                    p.anim_clamped,
                    frame_id,
                ))
            };
            let proj_ground_y = map
                .mesh
                .mesh
                .terrain_height_at(
                    f32::from(map.mesh.mesh.cell_width) * 0.5 - world_pos[0],
                    world_pos[2] + f32::from(map.mesh.mesh.cell_height) * 0.5,
                )
                .min(world_pos[1]);
            let proj_shadow_anchor = Some(ShadowPerturbAnchor {
                eval_pos: world_pos,
                ground_y: proj_ground_y,
            });
            if let Some(alpha_tested) = alpha_tested_opt {
                let entry = VisibleModelEntry {
                    skmd_idx,
                    part_idx,
                    pose_ref,
                    alpha_tested,
                    uniforms: model_u,
                    shadow_anchor: proj_shadow_anchor,
                };
                if fade_alpha < 0.999 {
                    if in_camera {
                        visible_translucent.push(entry);
                    }
                } else {
                    if in_camera {
                        visible_dynamic.push(entry);
                    }
                    if in_shadow {
                        shadow_dynamic.push(entry);
                    }
                }
            }

            let owner = if p.skelmodel_id != 0 {
                DynamicEffectOwner::SkelModel(p.skelmodel_id)
            } else {
                DynamicEffectOwner::Projectile(p.object_index)
            };
            let prev_lpgr_len = dynamic_lpgrs.len();
            if has_lpgr_attachments {
                self.collect_part_lpgrs(
                    owner,
                    0,
                    skmd_idx,
                    part_idx,
                    pose_ref,
                    matrix,
                    sim_matrix,
                    lpgr_spawn_prev_delta,
                    effect_seed,
                    pcol,
                    dynamic_lpgrs,
                );
            }

            if !suppress_attachments && (has_skmd_attachments || !p.attached_skmds.is_empty()) {
                self.emit_attached_skmds(
                    device,
                    queue,
                    &map.archive,
                    owner,
                    skmd_idx,
                    part_idx,
                    pose_ref,
                    matrix,
                    matrix,
                    sim_matrix,
                    lpgr_spawn_prev_delta,
                    pcol,
                    scol,
                    &p.attached_skmd_parts,
                    Some(&p.attached_skmds),
                    effect_seed,
                    sim_tick,
                    0,
                    in_camera.then_some(&mut *visible_dynamic),
                    in_shadow.then_some(&mut *shadow_dynamic),
                    proj_shadow_anchor,
                    dynamic_lpgrs,
                );
            }
            if dynamic_lpgrs.len() > prev_lpgr_len {
                let proj_vel = [
                    -(f32::from(p.vx) / 512.0) * 30.0,
                    (f32::from(p.vz) / 512.0) * 30.0,
                    (f32::from(p.vy) / 512.0) * 30.0,
                ];
                for eff in &mut dynamic_lpgrs[prev_lpgr_len..] {
                    eff.world_vel = Some(proj_vel);
                }
            }
        }
    }

    fn collect_ragdoll_visual_props(&mut self, ctx: &mut CollectVisibleModelsCtx<'_, '_>) {
        let device = ctx.device;
        let queue = ctx.queue;
        let map = ctx.map;
        let cam_target = ctx.cam_target;
        let cull_radius_sq = ctx.cull_radius_sq;
        let camera_frustum = ctx.camera_frustum;
        let shadow_frustum = ctx.shadow_frustum;
        let frame_id = ctx.frame_id;
        let ragdolls = ctx.ragdolls.as_deref_mut();
        let visible_dynamic: &mut Vec<VisibleModelEntry> = ctx.visible_dynamic;
        let shadow_dynamic: &mut Vec<VisibleModelEntry> = ctx.shadow_dynamic;
        let dynamic_lpgrs: &mut Vec<DynamicBoneEffect> = ctx.dynamic_lpgrs;
        let pending_visual_lpgrs: &mut Vec<PendingVisualLpgr> = ctx.pending_visual_lpgrs;

        if let Some(rm) = ragdolls {
            let mut visual_props = std::mem::take(&mut self.scratch_visual_props);
            visual_props.clear();
            visual_props.extend(rm.visual_props());
            for vp in visual_props.drain(..) {
                let dx = vp.world_pos[0] - cam_target[0];
                let dz = vp.world_pos[2] - cam_target[2];
                if dx * dx + dz * dz > cull_radius_sq {
                    continue;
                }
                const COARSE_PROP_RADIUS: f32 = 8.0;
                let coarse_in_cam =
                    camera_frustum.intersects_sphere(vp.world_pos, COARSE_PROP_RADIUS);
                let coarse_in_shadow =
                    shadow_frustum.intersects_sphere(vp.world_pos, COARSE_PROP_RADIUS);
                if !coarse_in_cam && !coarse_in_shadow {
                    continue;
                }
                let (pcol, scol) =
                    self.resolve_unit_team_colors(&map.archive, vp.unit_tag, vp.team_colors);
                let Some(skmd_idx) =
                    self.ensure_skmd(&map.archive, vp.skmd_id, "idle", pcol, scol, device, queue)
                else {
                    continue;
                };
                let (part_idx, default_anim, alpha_tested) = {
                    let cached = &self.skmd_cache[skmd_idx];
                    let part_idx = cached.pick_part_index(vp.req_part, vp.seed);
                    let alpha_tested = cached.parts.get(part_idx).map(|p| p.gpu.alpha_tested);
                    (part_idx, cached.default_anim, alpha_tested)
                };
                let bounds = self.ensure_part_bounds(skmd_idx, part_idx);
                let scale = mat4_max_scale(&vp.world_matrix);
                let bound_center = transform_point_mat4(&vp.world_matrix, bounds.center);
                let world_mesh_radius = bounds.mesh_radius * scale;
                let bound_radius = world_mesh_radius + 0.5;
                let in_camera =
                    coarse_in_cam && camera_frustum.intersects_sphere(bound_center, bound_radius);
                let casts_shadow = world_mesh_radius >= TINY_PROJECTILE_SHADOW_MIN_RADIUS
                    && (vp.is_active || world_mesh_radius >= RESTING_DEBRIS_SHADOW_MIN_RADIUS);
                let in_shadow = casts_shadow
                    && coarse_in_shadow
                    && shadow_frustum.intersects_sphere(bound_center, bound_radius);
                if !in_camera && !in_shadow {
                    continue;
                }
                let pose_ref = PoseBufferRef::Cached(self.ensure_cached_pose(
                    device,
                    skmd_idx,
                    part_idx,
                    Some(default_anim),
                    0.0,
                    false,
                    frame_id,
                ));
                if let Some(alpha_tested) = alpha_tested {
                    let vp_ground_y = map
                        .mesh
                        .mesh
                        .terrain_height_at(
                            f32::from(map.mesh.mesh.cell_width) * 0.5 - vp.world_pos[0],
                            vp.world_pos[2] + f32::from(map.mesh.mesh.cell_height) * 0.5,
                        )
                        .min(vp.world_pos[1]);
                    let entry = VisibleModelEntry {
                        skmd_idx,
                        part_idx,
                        pose_ref,
                        alpha_tested,
                        uniforms: M3ModelUniforms::from_matrix(vp.world_matrix),
                        shadow_anchor: Some(ShadowPerturbAnchor {
                            eval_pos: vp.world_pos,
                            ground_y: vp_ground_y,
                        }),
                    };
                    if in_camera {
                        visible_dynamic.push(entry);
                    }
                    if in_shadow {
                        shadow_dynamic.push(entry);
                    }
                }

                if vp.is_active
                    && let Some(lpgr_tag) = vp.contrail_lpgr
                {
                    dynamic_lpgrs.push(DynamicBoneEffect {
                        owner: DynamicEffectOwner::VisualProp(vp.id),
                        slot: 0x3000,
                        render_world_pos: vp.world_pos,
                        sim_world_pos: vp.world_pos,
                        spawn_prev_world_pos: None,
                        world_vel: None,
                        tag: BoneEffectTag::Lpgr(lpgr_tag),
                        phase: (vp.seed as f32) * 1.13 + 0.29,
                        owner_color: pcol,
                    });
                }
            }
            self.scratch_visual_props = visual_props;
            let vis_blood = rm.drain_pending_blood_marks();
            let vis_stains = rm.drain_pending_ground_stains();
            if !vis_blood.is_empty() || !vis_stains.is_empty() {
                self.paint_stains(queue, map, &vis_blood, &vis_stains);
            }
            pending_visual_lpgrs.extend(rm.drain_pending_lpgrs());
        }
    }
}
