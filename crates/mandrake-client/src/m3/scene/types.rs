use std::collections::HashMap;
use std::sync::Arc;

use mandrake_common::FourCC;
use mandrake_m3_render::tree_sway::TreeSwayInstance;
use mandrake_m3_render::{M3ModelUniforms, M3ShadowMapUniforms};
use mandrake_m3_sim::{M3ProjectileSnapshot, M3ScenerySnapshot};
use mandrake_render::PointLight;
use mandrake_view::m3::{M3GlobalLight, m3_bone_matrix_yup, m3_mat4_mul};

use super::super::effects::{DynamicBoneEffect, DynamicEffectOwner, LpgrChainInfo};
use super::super::skmd::SkmdPoseKey;

pub(in crate::m3) const BASE_MODEL_CULL_RADIUS: f32 = 40.0;
pub(in crate::m3) const TINY_PROJECTILE_SHADOW_MIN_RADIUS: f32 = 0.05;
pub(in crate::m3) const RESTING_DEBRIS_SHADOW_MIN_RADIUS: f32 = 0.75;
pub(in crate::m3) const SCENERY_SPATIAL_CHUNK_SIZE: f32 = 16.0;

#[inline]
pub(in crate::m3) fn f32_norm_bits(v: f32) -> u32 {
    if v == 0.0 { 0 } else { v.to_bits() }
}

#[inline]
pub(in crate::m3) fn vec3_norm_bits(v: [f32; 3]) -> [u32; 3] {
    [
        f32_norm_bits(v[0]),
        f32_norm_bits(v[1]),
        f32_norm_bits(v[2]),
    ]
}

#[inline]
pub(in crate::m3) fn mat4_norm_bits(m: [[f32; 4]; 4]) -> [[u32; 4]; 4] {
    let mut out = [[0u32; 4]; 4];
    for c in 0..4 {
        for r in 0..4 {
            out[c][r] = f32_norm_bits(m[c][r]);
        }
    }
    out
}

#[derive(Clone, Copy, Debug)]
pub(in crate::m3) struct Frustum {
    planes: [[f32; 4]; 6],
}

impl Frustum {
    pub(in crate::m3) fn from_view_proj(m: [[f32; 4]; 4]) -> Self {
        let row = |r: usize| [m[0][r], m[1][r], m[2][r], m[3][r]];
        let r0 = row(0);
        let r1 = row(1);
        let r2 = row(2);
        let r3 = row(3);
        let add = |a: [f32; 4], b: [f32; 4]| [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]];
        let sub = |a: [f32; 4], b: [f32; 4]| [a[0] - b[0], a[1] - b[1], a[2] - b[2], a[3] - b[3]];
        let normalize = |p: [f32; 4]| {
            let len = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
            if len > 1e-8 {
                let inv = 1.0 / len;
                [p[0] * inv, p[1] * inv, p[2] * inv, p[3] * inv]
            } else {
                [0.0, 0.0, 0.0, 1.0]
            }
        };
        // WebGPU/Vulkan clip depth is [0, 1], so the near plane is row2 rather than row3 + row2.
        Self {
            planes: [
                normalize(add(r3, r0)),
                normalize(sub(r3, r0)),
                normalize(add(r3, r1)),
                normalize(sub(r3, r1)),
                normalize(r2),
                normalize(sub(r3, r2)),
            ],
        }
    }

    #[inline]
    pub(in crate::m3) fn intersects_sphere(&self, center: [f32; 3], radius: f32) -> bool {
        let neg_r = -radius;
        for p in &self.planes {
            if p[0] * center[0] + p[1] * center[1] + p[2] * center[2] + p[3] < neg_r {
                return false;
            }
        }
        true
    }

    #[inline]
    pub(in crate::m3) fn intersects_aabb(&self, min: [f32; 3], max: [f32; 3]) -> bool {
        for p in &self.planes {
            let px = if p[0] >= 0.0 { max[0] } else { min[0] };
            let py = if p[1] >= 0.0 { max[1] } else { min[1] };
            let pz = if p[2] >= 0.0 { max[2] } else { min[2] };
            if p[0] * px + p[1] * py + p[2] * pz + p[3] < 0.0 {
                return false;
            }
        }
        true
    }

    pub(in crate::m3) fn plane_bits(&self) -> [[u32; 4]; 6] {
        let mut out = [[0u32; 4]; 6];
        for i in 0..6 {
            for j in 0..4 {
                out[i][j] = f32_norm_bits(self.planes[i][j]);
            }
        }
        out
    }
}

#[derive(Clone, Debug)]
pub(in crate::m3) struct ScenerySpatialChunk {
    pub(in crate::m3) pos_min_xz: [f32; 2],
    pub(in crate::m3) pos_max_xz: [f32; 2],
    pub(in crate::m3) bound_min: [f32; 3],
    pub(in crate::m3) bound_max: [f32; 3],
    pub(in crate::m3) has_lpgr: bool,
    pub(in crate::m3) start: u32,
    pub(in crate::m3) end: u32,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::m3) struct ScenerySpatialItem {
    pub(in crate::m3) index: u32,
    pub(in crate::m3) world_pos: [f32; 3],
    pub(in crate::m3) bound_center: [f32; 3],
    pub(in crate::m3) bound_radius: f32,
    pub(in crate::m3) has_lpgr: bool,
}

#[derive(Default, Debug)]
pub(in crate::m3) struct ScenerySpatialGrid {
    pub(in crate::m3) chunks: Vec<ScenerySpatialChunk>,
    pub(in crate::m3) entries: Vec<u32>,
}

impl ScenerySpatialGrid {
    pub(in crate::m3) fn build(&mut self, items: &[ScenerySpatialItem]) {
        self.chunks.clear();
        self.entries.clear();
        if items.is_empty() {
            return;
        }
        let inv_chunk = 1.0 / SCENERY_SPATIAL_CHUNK_SIZE;
        let mut cell_to_chunk: HashMap<(i32, i32), usize> = HashMap::new();
        let mut buckets: Vec<Vec<u32>> = Vec::new();
        for item in items {
            let cx = (item.world_pos[0] * inv_chunk).floor() as i32;
            let cz = (item.world_pos[2] * inv_chunk).floor() as i32;
            let r_pad = item.bound_radius.max(0.0) + 1e-3;
            let bmin = [
                item.bound_center[0] - r_pad,
                item.bound_center[1] - r_pad,
                item.bound_center[2] - r_pad,
            ];
            let bmax = [
                item.bound_center[0] + r_pad,
                item.bound_center[1] + r_pad,
                item.bound_center[2] + r_pad,
            ];
            if let Some(&chunk_idx) = cell_to_chunk.get(&(cx, cz)) {
                let chunk = &mut self.chunks[chunk_idx];
                chunk.pos_min_xz[0] = chunk.pos_min_xz[0].min(item.world_pos[0]);
                chunk.pos_min_xz[1] = chunk.pos_min_xz[1].min(item.world_pos[2]);
                chunk.pos_max_xz[0] = chunk.pos_max_xz[0].max(item.world_pos[0]);
                chunk.pos_max_xz[1] = chunk.pos_max_xz[1].max(item.world_pos[2]);
                for a in 0..3 {
                    chunk.bound_min[a] = chunk.bound_min[a].min(bmin[a]);
                    chunk.bound_max[a] = chunk.bound_max[a].max(bmax[a]);
                }
                chunk.has_lpgr |= item.has_lpgr;
                buckets[chunk_idx].push(item.index);
            } else {
                let chunk_idx = self.chunks.len();
                cell_to_chunk.insert((cx, cz), chunk_idx);
                self.chunks.push(ScenerySpatialChunk {
                    pos_min_xz: [item.world_pos[0], item.world_pos[2]],
                    pos_max_xz: [item.world_pos[0], item.world_pos[2]],
                    bound_min: bmin,
                    bound_max: bmax,
                    has_lpgr: item.has_lpgr,
                    start: 0,
                    end: 0,
                });
                buckets.push(vec![item.index]);
            }
        }
        self.entries.reserve(items.len());
        for (chunk, bucket) in self.chunks.iter_mut().zip(buckets.iter()) {
            let start = self.entries.len() as u32;
            self.entries.extend_from_slice(bucket);
            chunk.start = start;
            chunk.end = self.entries.len() as u32;
        }
    }

    pub(in crate::m3) fn query_into(
        &self,
        cam_target: [f32; 3],
        cull_radius_sq: f32,
        camera_frustum: &Frustum,
        shadow_frustum: &Frustum,
        out: &mut Vec<u32>,
    ) {
        out.clear();
        for chunk in &self.chunks {
            let dx = (chunk.pos_min_xz[0] - cam_target[0])
                .max(0.0)
                .max(cam_target[0] - chunk.pos_max_xz[0]);
            let dz = (chunk.pos_min_xz[1] - cam_target[2])
                .max(0.0)
                .max(cam_target[2] - chunk.pos_max_xz[1]);
            if dx * dx + dz * dz > cull_radius_sq {
                continue;
            }
            if !chunk.has_lpgr
                && !camera_frustum.intersects_aabb(chunk.bound_min, chunk.bound_max)
                && !shadow_frustum.intersects_aabb(chunk.bound_min, chunk.bound_max)
            {
                continue;
            }
            out.extend_from_slice(&self.entries[chunk.start as usize..chunk.end as usize]);
        }
        out.sort_unstable();
    }

    pub(in crate::m3) fn query_sphere_into(
        &self,
        center: [f32; 3],
        radius: f32,
        out: &mut Vec<u32>,
    ) {
        out.clear();
        let r_sq = radius * radius;
        for chunk in &self.chunks {
            let dx = (chunk.bound_min[0] - center[0])
                .max(0.0)
                .max(center[0] - chunk.bound_max[0]);
            let dy = (chunk.bound_min[1] - center[1])
                .max(0.0)
                .max(center[1] - chunk.bound_max[1]);
            let dz = (chunk.bound_min[2] - center[2])
                .max(0.0)
                .max(center[2] - chunk.bound_max[2]);
            if dx * dx + dy * dy + dz * dz > r_sq {
                continue;
            }
            out.extend_from_slice(&self.entries[chunk.start as usize..chunk.end as usize]);
        }
    }
}

#[derive(Default)]
pub(in crate::m3) struct ScenerySpatialState {
    pub(in crate::m3) source_arc: Option<Arc<[M3ScenerySnapshot]>>,
    pub(in crate::m3) static_epoch: u64,
    pub(in crate::m3) static_grid: ScenerySpatialGrid,
    pub(in crate::m3) dynamic_grid: ScenerySpatialGrid,
    pub(in crate::m3) sway_indices: Vec<u32>,
    pub(in crate::m3) has_held_anim_scenery: bool,
    pub(in crate::m3) scratch_build_static: Vec<ScenerySpatialItem>,
    pub(in crate::m3) scratch_build_dynamic: Vec<ScenerySpatialItem>,
    pub(in crate::m3) scratch_query_indices: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::m3) struct StaticSceneryCacheKey {
    pub(in crate::m3) has_snapshot: bool,
    pub(in crate::m3) static_scenery_epoch: u64,
    pub(in crate::m3) camera_vp_bits: [[u32; 4]; 4],
    pub(in crate::m3) shadow_vp_bits: [[u32; 4]; 4],
    pub(in crate::m3) cam_target_bits: [u32; 3],
    pub(in crate::m3) cull_radius_sq_bits: u32,
    pub(in crate::m3) held_anim_alpha_bits: Option<u32>,
}

#[derive(Clone, Copy)]
pub(in crate::m3) struct OrderedStaticLpgr {
    pub(in crate::m3) scenery_idx: u32,
    pub(in crate::m3) effect: DynamicBoneEffect,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::m3) struct LocalBounds {
    pub(in crate::m3) center: [f32; 3],
    pub(in crate::m3) mesh_radius: f32,
    pub(in crate::m3) origin_radius: f32,
}

#[inline]
pub(super) fn transform_point_mat4(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
        m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
        m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
    ]
}

#[inline]
pub(super) fn mat4_max_scale(m: &[[f32; 4]; 4]) -> f32 {
    let sx = m[0][0] * m[0][0] + m[0][1] * m[0][1] + m[0][2] * m[0][2];
    let sy = m[1][0] * m[1][0] + m[1][1] * m[1][1] + m[1][2] * m[1][2];
    let sz = m[2][0] * m[2][0] + m[2][1] * m[2][1] + m[2][2] * m[2][2];
    sx.max(sy).max(sz).sqrt()
}

#[inline]
pub(in crate::m3) fn projectile_casts_shadow(
    p: &M3ProjectileSnapshot,
    world_mesh_radius: f32,
    fade_alpha: f32,
) -> bool {
    if fade_alpha < 0.999 || world_mesh_radius < TINY_PROJECTILE_SHADOW_MIN_RADIUS {
        return false;
    }
    let resting = p.vx == 0 && p.vy == 0 && p.vz == 0;
    !(resting && world_mesh_radius < RESTING_DEBRIS_SHADOW_MIN_RADIUS)
}

pub(in crate::m3) type UnitTeamColors = (Option<[u8; 3]>, Option<[u8; 3]>);

pub(in crate::m3) const POSE_BLEND_STEPS: u8 = 8;
pub(in crate::m3) const MAX_BLENDED_POSE_CACHE: usize = 256;
pub(in crate::m3) const BLENDED_POSE_STALE_FRAMES: u64 = 16;
pub(in crate::m3) const TREE_SWAY_BONE_EPS: f32 = 5e-4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::m3) struct BlendedPoseKey {
    pub(in crate::m3) skmd_idx: usize,
    pub(in crate::m3) part_idx: usize,
    pub(in crate::m3) anim_index: usize,
    pub(in crate::m3) q_frame: u32,
    pub(in crate::m3) prev_anim: usize,
    pub(in crate::m3) prev_frame: usize,
    pub(in crate::m3) q_blend: u8,
}

pub(in crate::m3) struct CachedBlendedPose {
    pub(in crate::m3) verts: Vec<mandrake_view::model::ModelVertex>,
    pub(in crate::m3) bones: Vec<[[f32; 4]; 4]>,
    pub(in crate::m3) last_used_frame: u64,
    pub(in crate::m3) version: u64,
}

pub(in crate::m3) struct CachedTreeSway {
    pub(in crate::m3) skmd_idx: usize,
    pub(in crate::m3) part_idx: usize,
    pub(in crate::m3) x: i32,
    pub(in crate::m3) y: i32,
    pub(in crate::m3) z: i32,
    pub(in crate::m3) facing: u16,
    pub(in crate::m3) instance: TreeSwayInstance,
    pub(in crate::m3) cached_verts: Vec<mandrake_view::model::ModelVertex>,
    pub(in crate::m3) cached_bones: Vec<[[f32; 4]; 4]>,
    pub(in crate::m3) cached_tick: Option<u32>,
    pub(in crate::m3) cached_q_alpha: u8,
    pub(in crate::m3) version: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::m3) enum DynamicArenaEntryId {
    SwayTree { object_index: usize, version: u64 },
    BlendedPose { key: BlendedPoseKey, version: u64 },
    Ragdoll { version: u64 },
}

pub(in crate::m3) fn bones_within_eps(a: &[[[f32; 4]; 4]], b: &[[[f32; 4]; 4]], eps: f32) -> bool {
    if a.len() != b.len() {
        return false;
    }
    for (ma, mb) in a.iter().zip(b.iter()) {
        for col in 0..4 {
            for row in 0..4 {
                if (ma[col][row] - mb[col][row]).abs() > eps {
                    return false;
                }
            }
        }
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::m3) enum PoseBufferRef {
    Cached(SkmdPoseKey),
    DynamicArena(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::m3) struct PointShadowDynKey {
    skmd_idx: usize,
    part_idx: usize,
    pose_ref: PoseBufferRef,
    translation_bits: [u32; 4],
}

impl PointShadowDynKey {
    #[inline]
    pub(in crate::m3) fn from_entry(entry: &VisibleModelEntry) -> Self {
        Self {
            skmd_idx: entry.skmd_idx,
            part_idx: entry.part_idx,
            pose_ref: entry.pose_ref,
            translation_bits: entry.uniforms.model_matrix[3].map(f32::to_bits),
        }
    }
}

pub(in crate::m3) fn deduplicate_point_shadow_dynamic_entries(
    shadow_dynamic: &[VisibleModelEntry],
    visible_dynamic: &[VisibleModelEntry],
    seen_keys: &mut std::collections::HashSet<PointShadowDynKey>,
    out: &mut Vec<VisibleModelEntry>,
) {
    seen_keys.clear();
    out.clear();
    for entry in shadow_dynamic {
        if entry.uniforms.tint[3] < 0.5 {
            continue;
        }
        seen_keys.insert(PointShadowDynKey::from_entry(entry));
        out.push(*entry);
    }
    for entry in visible_dynamic {
        if entry.uniforms.tint[3] < 0.5 {
            continue;
        }
        if seen_keys.insert(PointShadowDynKey::from_entry(entry)) {
            out.push(*entry);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::m3) struct ShadowPerturbAnchor {
    pub(in crate::m3) eval_pos: [f32; 3],
    pub(in crate::m3) ground_y: f32,
}

#[derive(Clone, Copy)]
pub(in crate::m3) struct VisibleModelEntry {
    pub(in crate::m3) skmd_idx: usize,
    pub(in crate::m3) part_idx: usize,
    pub(in crate::m3) pose_ref: PoseBufferRef,
    pub(in crate::m3) alpha_tested: bool,
    pub(in crate::m3) uniforms: M3ModelUniforms,
    pub(in crate::m3) shadow_anchor: Option<ShadowPerturbAnchor>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::m3) struct InstancedBatchSpec {
    pub(in crate::m3) skmd_idx: usize,
    pub(in crate::m3) part_idx: usize,
    pub(in crate::m3) pose_ref: PoseBufferRef,
    pub(in crate::m3) start: u32,
    pub(in crate::m3) end: u32,
}

#[derive(Clone, Copy)]
pub(in crate::m3) struct CachedSceneryTransform {
    pub(in crate::m3) object_index: usize,
    pub(in crate::m3) x: i32,
    pub(in crate::m3) y: i32,
    pub(in crate::m3) z: i32,
    pub(in crate::m3) facing: u16,
    pub(in crate::m3) pitch: i16,
    pub(in crate::m3) roll: i16,
    pub(in crate::m3) scale: i16,
    pub(in crate::m3) skmd_tag: FourCC,
    pub(in crate::m3) skmd_part: i16,
    pub(in crate::m3) sway: bool,
    pub(in crate::m3) animated_or_attached: bool,
    pub(in crate::m3) skmd_idx: usize,
    pub(in crate::m3) part_idx: usize,
    pub(in crate::m3) alpha_tested: bool,
    pub(in crate::m3) has_lpgr_attachments: bool,
    pub(in crate::m3) world_pos: [f32; 3],
    pub(in crate::m3) bound_center: [f32; 3],
    pub(in crate::m3) bound_radius: f32,
    pub(in crate::m3) uniforms: M3ModelUniforms,
}

#[derive(Clone, Copy)]
pub(in crate::m3) struct CachedProjectileTransform {
    pub(in crate::m3) object_generation: u32,
    pub(in crate::m3) x: i32,
    pub(in crate::m3) y: i32,
    pub(in crate::m3) z: i32,
    pub(in crate::m3) facing: u16,
    pub(in crate::m3) pitch: i16,
    pub(in crate::m3) roll: i16,
    pub(in crate::m3) scale: i16,
    pub(in crate::m3) skmd_tag: FourCC,
    pub(in crate::m3) skmd_part: u16,
    pub(in crate::m3) unit_tag: Option<FourCC>,
    pub(in crate::m3) team_colors: Option<([u8; 3], [u8; 3])>,
    pub(in crate::m3) skelmodel_id: u64,
    pub(in crate::m3) stable_tick: u32,
    pub(in crate::m3) skmd_idx: usize,
    pub(in crate::m3) part_idx: usize,
    pub(in crate::m3) alpha_tested: bool,
    pub(in crate::m3) has_lpgr_attachments: bool,
    pub(in crate::m3) has_skmd_attachments: bool,
    pub(in crate::m3) world_pos: [f32; 3],
    pub(in crate::m3) yaw: f32,
    pub(in crate::m3) pitch_rad: f32,
    pub(in crate::m3) roll_rad: f32,
    pub(in crate::m3) scale_f: f32,
    pub(in crate::m3) bound_radius: f32,
    pub(in crate::m3) casts_shadow: bool,
    pub(in crate::m3) uniforms: M3ModelUniforms,
    pub(in crate::m3) primary_color: Option<[u8; 3]>,
    pub(in crate::m3) secondary_color: Option<[u8; 3]>,
}

pub(in crate::m3) fn pack_instanced_batches(
    entries: &mut [VisibleModelEntry],
    sort_opaque: bool,
    uniforms_out: &mut Vec<M3ModelUniforms>,
    batches_out: &mut Vec<InstancedBatchSpec>,
) {
    if sort_opaque {
        entries.sort_by_key(|e| (e.alpha_tested, e.skmd_idx, e.part_idx, e.pose_ref));
    }
    for entry in entries.iter() {
        let idx = uniforms_out.len() as u32;
        uniforms_out.push(entry.uniforms);
        if let Some(last) = batches_out.last_mut()
            && last.skmd_idx == entry.skmd_idx
            && last.part_idx == entry.part_idx
            && last.pose_ref == entry.pose_ref
            && last.end == idx
        {
            last.end = idx + 1;
        } else {
            batches_out.push(InstancedBatchSpec {
                skmd_idx: entry.skmd_idx,
                part_idx: entry.part_idx,
                pose_ref: entry.pose_ref,
                start: idx,
                end: idx + 1,
            });
        }
    }
}

pub(in crate::m3) fn pack_shadow_instanced_batches(
    entries: &mut [VisibleModelEntry],
    light: &M3GlobalLight,
    local_lights: &[PointLight],
    uniforms_out: &mut Vec<M3ModelUniforms>,
    batches_out: &mut Vec<InstancedBatchSpec>,
) {
    entries.sort_by_key(|e| (e.alpha_tested, e.skmd_idx, e.part_idx, e.pose_ref));
    let global_slope =
        (!local_lights.is_empty()).then(|| M3ShadowMapUniforms::global_shadow_slope(light));
    for entry in entries.iter() {
        let idx = uniforms_out.len() as u32;
        let mut uniforms = entry.uniforms;
        if let (Some(global_slope), Some(anchor)) = (global_slope, entry.shadow_anchor) {
            uniforms.model_matrix = M3ShadowMapUniforms::shear_model_matrix_for_local_lights(
                uniforms.model_matrix,
                anchor.eval_pos,
                anchor.ground_y,
                global_slope,
                light,
                local_lights,
            );
        }
        uniforms_out.push(uniforms);
        if let Some(last) = batches_out.last_mut()
            && last.skmd_idx == entry.skmd_idx
            && last.part_idx == entry.part_idx
            && last.pose_ref == entry.pose_ref
            && last.end == idx
        {
            last.end = idx + 1;
        } else {
            batches_out.push(InstancedBatchSpec {
                skmd_idx: entry.skmd_idx,
                part_idx: entry.part_idx,
                pose_ref: entry.pose_ref,
                start: idx,
                end: idx + 1,
            });
        }
    }
}
pub(in crate::m3) type StaticAttachmentEntry = (
    usize,
    usize,
    SkmdPoseKey,
    [[f32; 4]; 4],
    Option<[u8; 3]>,
    Option<[u8; 3]>,
    usize,
    bool,
    bool,
);
pub(in crate::m3) type LpgrLightEntry = (
    (DynamicEffectOwner, FourCC, usize),
    [f32; 3],
    f32,
    f32,
    std::sync::Arc<LpgrChainInfo>,
);
pub(in crate::m3) type DetachedLightEntry = ([f32; 3], f32, f32, FourCC, f32);

pub(in crate::m3) fn flicker_multiplier(t_sec: f32, phase: f32) -> f32 {
    0.92 + 0.08 * (t_sec * 11.0 + phase * 2.7).sin() + 0.05 * (t_sec * 19.0 + phase * 5.3).cos()
}

pub(in crate::m3) fn light_sort_key(pl: &PointLight, cam_target: [f32; 3]) -> f32 {
    ((pl.pos[0] - cam_target[0]).powi(2) + (pl.pos[2] - cam_target[2]).powi(2)).sqrt() - pl.pos[3]
}

pub(in crate::m3) use mandrake_m3_render::load_m3_mesh_envmap_rgba;

pub(super) fn attached_child_world_matrices(
    parent_world: [[f32; 4]; 4],
    parent_lpgr_world: [[f32; 4]; 4],
    bone_zup: [[f32; 4]; 4],
    parent_scale: f32,
    child_scale: f32,
) -> ([[f32; 4]; 4], [[f32; 4]; 4]) {
    // Attached skmd meshes inherit the parent's part scale instead of their own part.scale.
    let rel_scale = if child_scale > 1e-6 {
        parent_scale / child_scale
    } else {
        parent_scale
    };
    let mesh_bone_yup = m3_bone_matrix_yup(bone_zup, parent_scale, rel_scale);
    let child_world = m3_mat4_mul(parent_world, mesh_bone_yup);
    // Particle emitters evaluate attached bones in the child's own part.scale under the
    // parent bone's unscaled rotation, so they do not inherit the mesh rel_scale ratio.
    let lpgr_bone_yup = m3_bone_matrix_yup(bone_zup, parent_scale, 1.0);
    let child_lpgr_world = m3_mat4_mul(parent_lpgr_world, lpgr_bone_yup);
    (child_world, child_lpgr_world)
}

#[derive(Clone, Copy)]
pub(in crate::m3) struct UnitSelectionExtra {
    pub(super) mana_fraction: Option<f32>,
    pub(super) floats: bool,
    pub(super) alive: bool,
    pub(super) skmd_tag: Option<FourCC>,
    pub(super) skmd_part: u16,
}

pub(super) fn parse_skmd_selection_bounds(data: &[u8]) -> Vec<(f32, f32)> {
    if data.len() < mandrake_tag::m3::SkmdTag::HEADER_SIZE {
        return Vec::new();
    }
    let part_count = u16::from_be_bytes([data[8], data[9]]) as usize;
    if part_count > mandrake_tag::m3::SkmdTag::MAX_PARTS {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(part_count);
    for i in 0..part_count {
        let desc = 0x0c + i * 16;
        let offset =
            u32::from_be_bytes([data[desc], data[desc + 1], data[desc + 2], data[desc + 3]])
                as usize;
        let size = u32::from_be_bytes([
            data[desc + 4],
            data[desc + 5],
            data[desc + 6],
            data[desc + 7],
        ]) as usize;
        let Some(part) = offset
            .checked_add(size)
            .and_then(|end| data.get(offset..end))
        else {
            return Vec::new();
        };
        if part.len() < 0x5c {
            out.push((0.0, 0.0));
            continue;
        }
        let sel_r = i32::from_be_bytes([part[0x50], part[0x51], part[0x52], part[0x53]]);
        let sel_min_z = i32::from_be_bytes([part[0x54], part[0x55], part[0x56], part[0x57]]);
        let sel_max_z = i32::from_be_bytes([part[0x58], part[0x59], part[0x5a], part[0x5b]]);
        let radius_cells = (sel_r as f32 / 512.0).max(0.0);
        let height_cells = ((sel_max_z - sel_min_z) as f32 / 512.0).max(0.0);
        out.push((radius_cells, height_cells));
    }
    out
}

#[cfg(test)]
mod tests {
    use mandrake_m3_render::M3ShadowMapUniforms;
    use mandrake_view::camera::Camera;
    use mandrake_view::m3::M3GlobalLight;

    use super::*;

    #[test]
    fn scenery_spatial_grid_matches_linear_scan_across_frustums_and_lpgr() {
        let mut items = Vec::with_capacity(400);
        let mut seed = 0x1234_5678u32;
        let mut next_f = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / 16_777_216.0
        };
        for i in 0..400u32 {
            let x = (next_f() - 0.5) * 240.0;
            let z = (next_f() - 0.5) * 240.0;
            let y = (next_f() - 0.5) * 8.0;
            let bound_radius = 0.5 + next_f() * 7.5;
            let bound_center = [
                x + (next_f() - 0.5) * 1.5,
                y + bound_radius * 0.4,
                z + (next_f() - 0.5) * 1.5,
            ];
            let has_lpgr = i % 23 == 0;
            items.push(ScenerySpatialItem {
                index: i,
                world_pos: [x, y, z],
                bound_center,
                bound_radius,
                has_lpgr,
            });
        }

        let mut grid = ScenerySpatialGrid::default();
        grid.build(&items);
        assert!(grid.chunks.len() > 40);

        let light = M3GlobalLight::default();
        let views = [
            ([0.0, 0.0, 0.0], 14.0, 0.0, 0.65, 40.0),
            ([55.0, 1.0, -40.0], 18.0, 1.1, 0.55, 45.0),
            ([-70.0, 0.0, 65.0], 12.0, 2.4, 0.70, 40.0),
            ([20.0, 2.0, 80.0], 26.0, -0.7, 0.50, 65.0),
            ([-35.0, -1.0, -75.0], 10.0, 3.1, 0.80, 40.0),
        ];

        let mut candidates = Vec::new();
        for (target, dist, yaw, pitch, cull_r) in views {
            let cam = Camera::new(target, dist, yaw, pitch);
            let vp = cam.view_proj_matrix(16.0 / 9.0).to_cols_array_2d();
            let shadow_u = M3ShadowMapUniforms::from_light_and_target(
                &light,
                target,
                (dist * 1.15).clamp(6.0, 32.0),
            );
            let cam_frustum = Frustum::from_view_proj(vp);
            let shadow_frustum = Frustum::from_view_proj(shadow_u.light_view_proj);
            let cull_r_sq = cull_r * cull_r;

            let linear_visible: Vec<u32> = items
                .iter()
                .filter(|item| {
                    let dx = item.world_pos[0] - target[0];
                    let dz = item.world_pos[2] - target[2];
                    if dx * dx + dz * dz > cull_r_sq {
                        return false;
                    }
                    item.has_lpgr
                        || cam_frustum.intersects_sphere(item.bound_center, item.bound_radius)
                        || shadow_frustum.intersects_sphere(item.bound_center, item.bound_radius)
                })
                .map(|item| item.index)
                .collect();

            grid.query_into(
                target,
                cull_r_sq,
                &cam_frustum,
                &shadow_frustum,
                &mut candidates,
            );
            assert!(
                candidates.windows(2).all(|w| w[0] < w[1]),
                "spatial query must preserve strict ascending index order without duplicates"
            );

            let filtered_spatial: Vec<u32> = candidates
                .iter()
                .copied()
                .filter(|&idx| {
                    let item = &items[idx as usize];
                    let dx = item.world_pos[0] - target[0];
                    let dz = item.world_pos[2] - target[2];
                    if dx * dx + dz * dz > cull_r_sq {
                        return false;
                    }
                    item.has_lpgr
                        || cam_frustum.intersects_sphere(item.bound_center, item.bound_radius)
                        || shadow_frustum.intersects_sphere(item.bound_center, item.bound_radius)
                })
                .collect();
            assert_eq!(
                filtered_spatial, linear_visible,
                "spatial chunk query + per-item test must exactly match linear scan"
            );
            assert!(
                candidates.len() < items.len() / 2,
                "expected spatial grid to cull >50% of map items, visited {} of {}",
                candidates.len(),
                items.len()
            );
        }
    }

    #[test]
    fn scenery_spatial_grid_query_sphere_matches_linear_scan() {
        let mut items = Vec::with_capacity(200);
        let mut seed = 0x9e37_79b9u32;
        let mut next_f = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / 16_777_216.0
        };
        for i in 0..200u32 {
            let x = (next_f() - 0.5) * 160.0;
            let z = (next_f() - 0.5) * 160.0;
            let y = (next_f() - 0.5) * 6.0;
            let bound_radius = 0.5 + next_f() * 4.5;
            items.push(ScenerySpatialItem {
                index: i,
                world_pos: [x, y, z],
                bound_center: [x, y + bound_radius * 0.3, z],
                bound_radius,
                has_lpgr: false,
            });
        }
        let mut grid = ScenerySpatialGrid::default();
        grid.build(&items);

        let mut candidates = Vec::new();
        for (center, radius) in [
            ([0.0, 0.5, 0.0], 10.0),
            ([35.0, 1.0, -25.0], 14.0),
            ([-45.0, 0.0, 40.0], 8.5),
        ] {
            grid.query_sphere_into(center, radius, &mut candidates);
            let mut from_grid: Vec<u32> = candidates
                .iter()
                .copied()
                .filter(|&idx| {
                    let item = &items[idx as usize];
                    let dx = item.bound_center[0] - center[0];
                    let dy = item.bound_center[1] - center[1];
                    let dz = item.bound_center[2] - center[2];
                    let limit = radius + item.bound_radius;
                    dx * dx + dy * dy + dz * dz <= limit * limit
                })
                .collect();
            from_grid.sort_unstable();
            let linear: Vec<u32> = items
                .iter()
                .filter(|item| {
                    let dx = item.bound_center[0] - center[0];
                    let dy = item.bound_center[1] - center[1];
                    let dz = item.bound_center[2] - center[2];
                    let limit = radius + item.bound_radius;
                    dx * dx + dy * dy + dz * dz <= limit * limit
                })
                .map(|item| item.index)
                .collect();
            assert_eq!(from_grid, linear);
            assert!(candidates.len() < items.len() / 2);
        }
    }

    #[test]
    fn static_scenery_cache_key_normalizes_zero_and_invalidates_on_changes() {
        let pos_zero = [[0.0f32; 4]; 4];
        let neg_zero = [[-0.0f32; 4]; 4];
        let base = StaticSceneryCacheKey {
            has_snapshot: true,
            static_scenery_epoch: 1,
            camera_vp_bits: mat4_norm_bits(pos_zero),
            shadow_vp_bits: mat4_norm_bits(pos_zero),
            cam_target_bits: vec3_norm_bits([0.0, -0.0, 1.0]),
            cull_radius_sq_bits: f32_norm_bits(1600.0),
            held_anim_alpha_bits: None,
        };
        let same = StaticSceneryCacheKey {
            camera_vp_bits: mat4_norm_bits(neg_zero),
            shadow_vp_bits: mat4_norm_bits(neg_zero),
            cam_target_bits: vec3_norm_bits([-0.0, 0.0, 1.0]),
            ..base
        };
        assert_eq!(base, same);

        let mut diff_epoch = base;
        diff_epoch.static_scenery_epoch = 2;
        assert_ne!(base, diff_epoch);

        let mut diff_cam = base;
        diff_cam.camera_vp_bits[0][0] = 1.0f32.to_bits();
        assert_ne!(base, diff_cam);

        let mut diff_shadow = base;
        diff_shadow.shadow_vp_bits[3][0] = 1.0f32.to_bits();
        assert_ne!(base, diff_shadow);

        let mut diff_alpha = base;
        diff_alpha.held_anim_alpha_bits = Some(0.5f32.to_bits());
        assert_ne!(base, diff_alpha);
    }

    #[test]
    fn point_shadow_dynamic_dedup_matches_per_slot_linear_scan() {
        let make_entry = |skmd_idx: usize,
                          part_idx: usize,
                          pose_ref: PoseBufferRef,
                          pos: [f32; 3],
                          alpha: f32| {
            let m = [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [pos[0], pos[1], pos[2], 1.0],
            ];
            let mut uniforms = M3ModelUniforms::from_matrix(m);
            uniforms.tint[3] = alpha;
            VisibleModelEntry {
                skmd_idx,
                part_idx,
                pose_ref,
                alpha_tested: false,
                uniforms,
                shadow_anchor: None,
            }
        };
        let pose_a = PoseBufferRef::DynamicArena(64);
        let pose_b = PoseBufferRef::DynamicArena(128);
        let shadow_dynamic = vec![
            make_entry(0, 0, pose_a, [2.0, 0.0, 1.0], 1.0),
            make_entry(1, 0, pose_b, [3.0, 0.0, 2.0], 0.2),
            make_entry(2, 1, pose_a, [12.0, 0.0, 0.0], 1.0),
            make_entry(0, 0, pose_a, [2.0, 0.0, 1.0], 1.0),
        ];
        let visible_dynamic = vec![
            make_entry(0, 0, pose_a, [2.0, 0.0, 1.0], 1.0),
            make_entry(1, 0, pose_b, [3.0, 0.0, 2.0], 1.0),
            make_entry(1, 0, pose_b, [3.0, 0.0, 2.0], 1.0),
            make_entry(3, 0, pose_b, [4.0, 0.0, 1.0], 0.4),
            make_entry(4, 0, pose_b, [5.0, 0.0, -1.0], 1.0),
        ];

        let mut seen_keys = std::collections::HashSet::new();
        let mut deduped = Vec::new();
        deduplicate_point_shadow_dynamic_entries(
            &shadow_dynamic,
            &visible_dynamic,
            &mut seen_keys,
            &mut deduped,
        );

        let lights: [([f32; 3], f32); 3] = [
            ([0.0, 0.5, 0.0], 8.0),
            ([10.0, 0.5, 0.0], 6.0),
            ([2.0, 0.5, 1.0], 12.0),
        ];
        for (origin, max_r) in lights {
            let limit_sq = (max_r + 2.0) * (max_r + 2.0);
            let is_self_emitter = |pos: [f32; 3]| {
                let ex = pos[0] - origin[0];
                let ey = pos[1] - origin[1];
                let ez = pos[2] - origin[2];
                ex * ex + ez * ez < 0.35 * 0.35 && ey.abs() < 1.5
            };
            let mut expected = Vec::new();
            for entry in &shadow_dynamic {
                if entry.uniforms.tint[3] < 0.5 {
                    continue;
                }
                let pos = [
                    entry.uniforms.model_matrix[3][0],
                    entry.uniforms.model_matrix[3][1],
                    entry.uniforms.model_matrix[3][2],
                ];
                let dx = pos[0] - origin[0];
                let dy = pos[1] - origin[1];
                let dz = pos[2] - origin[2];
                if dx * dx + dy * dy + dz * dz > limit_sq || is_self_emitter(pos) {
                    continue;
                }
                expected.push(*entry);
            }
            for entry in &visible_dynamic {
                if entry.uniforms.tint[3] < 0.5 {
                    continue;
                }
                let pos = [
                    entry.uniforms.model_matrix[3][0],
                    entry.uniforms.model_matrix[3][1],
                    entry.uniforms.model_matrix[3][2],
                ];
                let dx = pos[0] - origin[0];
                let dy = pos[1] - origin[1];
                let dz = pos[2] - origin[2];
                if dx * dx + dy * dy + dz * dz > limit_sq || is_self_emitter(pos) {
                    continue;
                }
                let already_added = expected.iter().any(|e| {
                    e.skmd_idx == entry.skmd_idx
                        && e.part_idx == entry.part_idx
                        && e.pose_ref == entry.pose_ref
                        && e.uniforms.model_matrix[3].map(f32::to_bits)
                            == entry.uniforms.model_matrix[3].map(f32::to_bits)
                });
                if !already_added {
                    expected.push(*entry);
                }
            }

            let mut actual = Vec::new();
            for entry in &deduped {
                let pos = [
                    entry.uniforms.model_matrix[3][0],
                    entry.uniforms.model_matrix[3][1],
                    entry.uniforms.model_matrix[3][2],
                ];
                let dx = pos[0] - origin[0];
                let dy = pos[1] - origin[1];
                let dz = pos[2] - origin[2];
                if dx * dx + dy * dy + dz * dz > limit_sq || is_self_emitter(pos) {
                    continue;
                }
                actual.push(*entry);
            }

            let sig = |e: &VisibleModelEntry| {
                (
                    e.skmd_idx,
                    e.part_idx,
                    e.pose_ref,
                    e.uniforms.model_matrix[3].map(f32::to_bits),
                )
            };
            let expected_sigs: Vec<_> = expected.iter().map(sig).collect();
            let actual_sigs: Vec<_> = actual.iter().map(sig).collect();
            assert_eq!(actual_sigs, expected_sigs);
        }
    }

    #[test]
    fn pack_shadow_instanced_batches_shears_only_anchored_entries_without_mutating_inputs() {
        let len = (2.0f32 * 2.0 + 2.0 * 2.0 + 3.0 * 3.0).sqrt();
        let light = M3GlobalLight {
            sun_dir: [2.0 / len, 3.0 / len, -2.0 / len],
            ..M3GlobalLight::default()
        };
        let torch = PointLight {
            pos: [10.0, 1.0, 2.0, 7.0],
            color: [1.0, 1.0, 0.25, 1.0],
        };
        let unit_mat = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [10.0, 0.0, -1.0, 1.0],
        ];
        let tree_mat = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [10.0, 0.0, -1.0, 1.0],
        ];
        let mut entries = vec![
            VisibleModelEntry {
                skmd_idx: 0,
                part_idx: 0,
                pose_ref: PoseBufferRef::DynamicArena(0),
                alpha_tested: false,
                uniforms: M3ModelUniforms::from_matrix(unit_mat),
                shadow_anchor: Some(ShadowPerturbAnchor {
                    eval_pos: [10.0, 0.0, -1.0],
                    ground_y: 0.0,
                }),
            },
            VisibleModelEntry {
                skmd_idx: 1,
                part_idx: 0,
                pose_ref: PoseBufferRef::DynamicArena(64),
                alpha_tested: false,
                uniforms: M3ModelUniforms::from_matrix(tree_mat),
                shadow_anchor: None,
            },
        ];

        let mut uniforms_out = Vec::new();
        let mut batches_out = Vec::new();
        pack_shadow_instanced_batches(
            &mut entries,
            &light,
            &[torch],
            &mut uniforms_out,
            &mut batches_out,
        );

        assert_eq!(uniforms_out.len(), 2);
        // Input entries stay unsheared for downstream point-light shadow cubemaps.
        assert_eq!(entries[0].uniforms.model_matrix, unit_mat);
        assert_eq!(entries[1].uniforms.model_matrix, tree_mat);
        // Anchored unit receives horizontal shear in column 1 (Y -> X/Z); unanchored tree does not.
        assert!(uniforms_out[0].model_matrix[1][2].abs() > 0.5);
        assert_eq!(uniforms_out[1].model_matrix, tree_mat);
    }
}
