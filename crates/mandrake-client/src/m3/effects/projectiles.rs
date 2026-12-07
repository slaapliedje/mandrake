use std::collections::HashMap;

use mandrake_common::FourCC;
use mandrake_m3_render::{FireVolumeInstance, M3_BILLBOARD_FLAG_PREMULT_ADDITIVE, SpriDef};
use mandrake_m3_sim::M3SimSnapshot;
use mandrake_render::billboard::grow_atlas_append;
use mandrake_render::{BillboardRenderer, TextureAtlas};
use mandrake_tag::TagArchive;
use mandrake_view::billboard::BillboardInstance;

use super::super::enhanced_fire::{
    ContrailScratch, DocoContrailPoint, DocoProjectileTip, EnhancedFireSink,
    collect_doco_contrail_enhanced,
};
use super::super::map::{M3Map, tag_data};
use super::super::skmd::{interpolate_projectile_transform, m3_fixed_to_world};
use super::super::textures::decode_txst_m3_spri_rgba_at;
use super::*;

#[derive(Clone)]
pub(in crate::m3) struct ProjectileSpriVariant {
    pub(in crate::m3) img_idx: usize,
    pub(in crate::m3) base_size: [f32; 2],
    pub(in crate::m3) layer_img_indices: Vec<usize>,
    pub(in crate::m3) layer_base_sizes: Vec<[f32; 2]>,
    pub(in crate::m3) layer_anchors: Vec<[f32; 2]>,
    pub(in crate::m3) colors: Vec<[f32; 4]>,
    pub(in crate::m3) scales: Vec<f32>,
    pub(in crate::m3) rotations_rad: Vec<f32>,
    pub(in crate::m3) durations: Vec<u32>,
    pub(in crate::m3) lifetime_ticks: u32,
    pub(in crate::m3) loop_count: i32,
    pub(in crate::m3) one_shot: bool,
    pub(in crate::m3) timed_life: bool,
}

pub(super) fn sample_spri_variant_at_ticks(
    variant: &ProjectileSpriVariant,
    age_f: f32,
    is_contrail: bool,
) -> Option<(usize, usize, f32)> {
    let nkf = variant.colors.len();
    if nkf == 0 {
        return None;
    }
    if is_contrail {
        if variant.timed_life && variant.loop_count > 0 && age_f >= variant.loop_count as f32 {
            return None;
        }
        let max_loops = if variant.one_shot {
            variant.loop_count.max(1) as f32
        } else {
            1.0
        };
        let total_life = (variant.lifetime_ticks.max(1) as f32) * max_loops;
        if age_f >= total_life {
            return None;
        }
    }
    let span = variant.lifetime_ticks.max(1) as f32;
    let mut rem = if variant.one_shot {
        age_f.min(span)
    } else {
        age_f.rem_euclid(span)
    };
    let mut kf = 0usize;
    let mut frac = 0.0f32;
    for i in 0..nkf {
        let d = variant.durations.get(i).copied().unwrap_or(1).max(1) as f32;
        if rem < d || i + 1 == nkf {
            kf = i;
            frac = (rem / d).clamp(0.0, 1.0);
            break;
        }
        rem -= d;
    }
    let next_kf = if kf + 1 < nkf {
        kf + 1
    } else if variant.one_shot {
        kf
    } else {
        0
    };
    Some((kf, next_kf, frac))
}

#[derive(Clone)]
pub(in crate::m3) struct ProjectileSpriEntry {
    pub(in crate::m3) variants: Vec<ProjectileSpriVariant>,
    pub(in crate::m3) max_contrail_age: u32,
}

pub(super) fn variant_max_contrail_age(v: &ProjectileSpriVariant) -> u32 {
    let max_loops = if v.one_shot {
        v.loop_count.max(1) as u32
    } else {
        1
    };
    let span = v.lifetime_ticks.max(1).saturating_mul(max_loops);
    if v.timed_life && v.loop_count > 0 {
        span.min(v.loop_count as u32)
    } else {
        span
    }
}

pub(in crate::m3) struct ProjectilePendingSpri {
    pub(in crate::m3) pos: [f32; 3],
    pub(in crate::m3) img_idx: usize,
    pub(in crate::m3) size: [f32; 2],
    pub(in crate::m3) anchor: [f32; 2],
    pub(in crate::m3) rot_rad: f32,
    pub(in crate::m3) tint: [f32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ProjectileSpritesDirtyKey {
    sim_tick: u32,
    prev_tick: Option<(u32, usize)>,
    alpha_bits: u32,
    eye_bits: [u32; 3],
    target_bits: [u32; 3],
    cull_radius_sq_bits: u32,
    frustum_bits: Option<[[u32; 4]; 6]>,
    fire_enabled: bool,
    contrails_summary: (usize, u64),
    projectiles_summary: (usize, u64),
}

fn summarize_contrails(
    contrails: &[mandrake_m3_sim::projectiles::M3SpriteContrailEvent],
) -> (usize, u64) {
    let mut h = contrails.len() as u64;
    if let Some(first) = contrails.first() {
        h = h
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
            .wrapping_add(u64::from(first.tick))
            ^ (u64::from(first.x as u32) << 32 | u64::from(first.y as u32))
            ^ u64::from(u32::from_be_bytes(first.spri_tag.0));
    }
    if let Some(last) = contrails.last() {
        h = h
            .wrapping_mul(0xbf58_476d_1ce4_e5b9)
            .wrapping_add(u64::from(last.tick))
            ^ (u64::from(last.x as u32) << 32 | u64::from(last.y as u32))
            ^ u64::from(u32::from_be_bytes(last.spri_tag.0));
    }
    (contrails.len(), h)
}

fn summarize_projectiles(projs: &[mandrake_m3_sim::M3ProjectileSnapshot]) -> (usize, u64) {
    let mut h = projs.len() as u64;
    if let Some(first) = projs.first() {
        h = h
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
            .wrapping_add(first.object_index as u64)
            ^ (u64::from(first.object_generation) << 32)
            ^ u64::from(first.x as u32)
            ^ (u64::from(first.y as u32) << 16);
    }
    if let Some(last) = projs.last() {
        h = h
            .wrapping_mul(0xbf58_476d_1ce4_e5b9)
            .wrapping_add(last.object_index as u64)
            ^ (u64::from(last.object_generation) << 32)
            ^ u64::from(last.x as u32)
            ^ (u64::from(last.y as u32) << 16);
    }
    (projs.len(), h)
}

pub(in crate::m3) struct M3ProjectileSprites {
    pub(in crate::m3) pending_images: Vec<image::RgbaImage>,
    pub(in crate::m3) pending_offsets: Vec<(i16, i16)>,
    pub(in crate::m3) spri_entries: HashMap<FourCC, Option<ProjectileSpriEntry>>,
    pub(in crate::m3) proj_birth_ticks: HashMap<usize, (FourCC, u32)>,
    pub(in crate::m3) scratch_seen_projs: std::collections::HashSet<usize>,
    pub(in crate::m3) last_tick: Option<u32>,
    pub(in crate::m3) atlas: Option<TextureAtlas>,
    pub(in crate::m3) instances_buf: DynamicBillboardBuffer,
    pub(in crate::m3) scratch_pending: Vec<ProjectilePendingSpri>,
    pub(in crate::m3) scratch_instances: Vec<BillboardInstance>,
    scratch_doco_points: Vec<DocoContrailPoint>,
    scratch_doco_tips: Vec<DocoProjectileTip>,
    cached_fire_volumes: Vec<FireVolumeInstance>,
    last_update_key: Option<ProjectileSpritesDirtyKey>,
    #[cfg(test)]
    pub(super) upload_count: u64,
}

impl M3ProjectileSprites {
    pub(in crate::m3) fn new() -> Self {
        Self {
            pending_images: Vec::new(),
            pending_offsets: Vec::new(),
            spri_entries: HashMap::new(),
            proj_birth_ticks: HashMap::new(),
            scratch_seen_projs: std::collections::HashSet::new(),
            last_tick: None,
            atlas: None,
            instances_buf: DynamicBillboardBuffer::default(),
            scratch_pending: Vec::new(),
            scratch_instances: Vec::new(),
            scratch_doco_points: Vec::new(),
            scratch_doco_tips: Vec::new(),
            cached_fire_volumes: Vec::new(),
            last_update_key: None,
            #[cfg(test)]
            upload_count: 0,
        }
    }

    pub(in crate::m3) fn flush_atlas(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        billboard_renderer: &BillboardRenderer,
    ) {
        if self.pending_images.is_empty() {
            return;
        }
        let next_atlas = grow_atlas_append(
            device,
            queue,
            &billboard_renderer.texture_bind_group_layout,
            self.atlas.as_ref(),
            &self.pending_images,
            &self.pending_offsets,
        );
        self.atlas = Some(next_atlas);
        self.pending_images.clear();
        self.pending_images.shrink_to_fit();
        self.pending_offsets.clear();
        self.pending_offsets.shrink_to_fit();
        self.last_update_key = None;
    }

    pub(in crate::m3) fn ensure_spri(
        &mut self,
        archive: &TagArchive,
        spri_id: FourCC,
    ) -> Option<&ProjectileSpriEntry> {
        if !self.spri_entries.contains_key(&spri_id) {
            let base_index = self.atlas.as_ref().map_or(0, TextureAtlas::frame_count);
            let loaded = tag_data(archive, b"spri", spri_id)
                .and_then(|raw| SpriDef::from_bytes(&raw))
                .and_then(|spri| {
                    let mut layer_entries = Vec::with_capacity(spri.layers.len());
                    for layer in &spri.layers {
                        let loaded_layer = layer.texture_stack.and_then(|txst_bytes| {
                            let txst_id = FourCC::new(txst_bytes);
                            let (w, h, rgba) = decode_txst_m3_spri_rgba_at(
                                archive,
                                txst_id,
                                layer.stack_index as usize,
                                layer.texture_index as usize,
                            )?;
                            let img = image::RgbaImage::from_raw(w, h, rgba)?;
                            let bw = layer.base_size[0].clamp(0.08, 4.0);
                            let bh = layer.base_size[1].clamp(0.08, 4.0);
                            let idx = base_index + self.pending_images.len();
                            self.pending_images.push(img);
                            self.pending_offsets.push(((w / 2) as i16, (h / 2) as i16));
                            Some((idx, [bw, bh], layer.anchor))
                        });
                        layer_entries.push(loaded_layer);
                    }

                    let first_valid = layer_entries.iter().flatten().next().copied();
                    let mut variants = Vec::new();
                    for anim in &spri.anims {
                        let first_layer_idx = anim.layer_indices.first().copied().unwrap_or(0);
                        let Some((img_idx, base_size, fallback_anchor)) = layer_entries
                            .get(first_layer_idx)
                            .and_then(Option::as_ref)
                            .copied()
                            .or(first_valid)
                        else {
                            continue;
                        };
                        let mut layer_img_indices = Vec::with_capacity(anim.layer_indices.len());
                        let mut layer_base_sizes = Vec::with_capacity(anim.layer_indices.len());
                        let mut layer_anchors = Vec::with_capacity(anim.layer_indices.len());
                        for &li in &anim.layer_indices {
                            let (l_idx, l_sz, l_anc) = layer_entries
                                .get(li)
                                .and_then(Option::as_ref)
                                .copied()
                                .unwrap_or((img_idx, base_size, fallback_anchor));
                            layer_img_indices.push(l_idx);
                            layer_base_sizes.push(l_sz);
                            layer_anchors.push(l_anc);
                        }
                        let durations: Vec<u32> =
                            anim.durations.iter().map(|&d| d.max(0) as u32).collect();
                        let dur_sum: u32 =
                            durations.iter().copied().fold(0u32, u32::saturating_add);
                        let lifetime_ticks = if dur_sum > 0 { dur_sum } else { 12 };
                        variants.push(ProjectileSpriVariant {
                            img_idx,
                            base_size,
                            layer_img_indices,
                            layer_base_sizes,
                            layer_anchors,
                            colors: anim.colors.clone(),
                            scales: anim.scales.clone(),
                            rotations_rad: anim.rotations_rad.clone(),
                            durations,
                            lifetime_ticks,
                            loop_count: anim.loop_count,
                            one_shot: (anim.flags & 2) != 0,
                            timed_life: (anim.flags & 4) != 0,
                        });
                    }
                    if variants.is_empty()
                        && let Some((img_idx, base_size, anchor)) = first_valid
                    {
                        variants.push(ProjectileSpriVariant {
                            img_idx,
                            base_size,
                            layer_img_indices: vec![img_idx],
                            layer_base_sizes: vec![base_size],
                            layer_anchors: vec![anchor],
                            colors: vec![[1.0, 1.0, 1.0, 1.0]],
                            scales: vec![1.0],
                            rotations_rad: vec![0.0],
                            durations: vec![12],
                            lifetime_ticks: 12,
                            loop_count: 1,
                            one_shot: false,
                            timed_life: false,
                        });
                    }
                    if variants.is_empty() {
                        None
                    } else {
                        let max_contrail_age = variants
                            .iter()
                            .map(variant_max_contrail_age)
                            .max()
                            .unwrap_or(0);
                        Some(ProjectileSpriEntry {
                            variants,
                            max_contrail_age,
                        })
                    }
                });
            self.spri_entries.insert(spri_id, loaded);
        }
        self.spri_entries.get(&spri_id).and_then(Option::as_ref)
    }

    #[cfg(all(test, feature = "slow-tests"))]
    #[allow(clippy::too_many_arguments)]
    pub(in crate::m3) fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        billboard_renderer: &mut BillboardRenderer,
        map: &M3Map,
        snapshot: &M3SimSnapshot,
        prev_snapshot: Option<&M3SimSnapshot>,
        prev_proj_lookup: &HashMap<usize, usize>,
        alpha: f32,
        camera_eye: [f32; 3],
        camera_target: [f32; 3],
        cull_radius_sq: f32,
        camera_frustum: Option<&super::super::scene::Frustum>,
        enhanced_fire: Option<EnhancedFireSink<'_>>,
    ) {
        let mut scratch = ContrailScratch::default();
        self.update_with_contrail_scratch(
            device,
            queue,
            billboard_renderer,
            map,
            snapshot,
            prev_snapshot,
            prev_proj_lookup,
            alpha,
            camera_eye,
            camera_target,
            cull_radius_sq,
            camera_frustum,
            enhanced_fire,
            &mut scratch,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::m3) fn update_with_contrail_scratch(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        billboard_renderer: &mut BillboardRenderer,
        map: &M3Map,
        snapshot: &M3SimSnapshot,
        prev_snapshot: Option<&M3SimSnapshot>,
        prev_proj_lookup: &HashMap<usize, usize>,
        alpha: f32,
        camera_eye: [f32; 3],
        camera_target: [f32; 3],
        cull_radius_sq: f32,
        camera_frustum: Option<&super::super::scene::Frustum>,
        enhanced_fire: Option<EnhancedFireSink<'_>>,
        contrail_scratch: &mut ContrailScratch,
    ) {
        let sim_tick = snapshot.tick;
        let alpha_clamped = alpha.clamp(0.0, 1.0);
        let fire_enabled = enhanced_fire.is_some();
        let dirty_key = ProjectileSpritesDirtyKey {
            sim_tick,
            prev_tick: prev_snapshot.map(|ps| (ps.tick, ps.projectiles.len())),
            alpha_bits: alpha_clamped.to_bits(),
            eye_bits: [
                camera_eye[0].to_bits(),
                camera_eye[1].to_bits(),
                camera_eye[2].to_bits(),
            ],
            target_bits: [
                camera_target[0].to_bits(),
                camera_target[1].to_bits(),
                camera_target[2].to_bits(),
            ],
            cull_radius_sq_bits: cull_radius_sq.to_bits(),
            frustum_bits: camera_frustum.map(super::super::scene::Frustum::plane_bits),
            fire_enabled,
            contrails_summary: summarize_contrails(&snapshot.sprite_contrails),
            projectiles_summary: summarize_projectiles(&snapshot.projectiles),
        };
        if self.pending_images.is_empty() && self.last_update_key == Some(dirty_key) {
            if let Some(sink) = enhanced_fire {
                sink.volumes.extend_from_slice(&self.cached_fire_volumes);
            }
            return;
        }

        let mut pending = std::mem::take(&mut self.scratch_pending);
        pending.clear();
        let rewound = self.last_tick.is_some_and(|prev| sim_tick < prev);
        if rewound {
            self.proj_birth_ticks.clear();
        }
        let tick_changed = self.last_tick != Some(sim_tick);
        self.last_tick = Some(sim_tick);

        let mut doco_points = std::mem::take(&mut self.scratch_doco_points);
        doco_points.clear();
        let mut doco_tips = std::mem::take(&mut self.scratch_doco_tips);
        doco_tips.clear();
        let mut last_tag_max_age: Option<(FourCC, u32)> = None;
        for ev in &snapshot.sprite_contrails {
            let age = sim_tick.saturating_sub(ev.tick);
            if let Some((prev_tag, max_age)) = last_tag_max_age
                && prev_tag == ev.spri_tag
                && age >= max_age
            {
                continue;
            }
            let world_pos = m3_fixed_to_world(&map.mesh.mesh, ev.x, ev.y, ev.z);
            let dx = world_pos[0] - camera_target[0];
            let dz = world_pos[2] - camera_target[2];
            if dx * dx + dz * dz > cull_radius_sq {
                continue;
            }
            if fire_enabled && ev.spri_tag == FourCC(*b"doco") {
                let hash = (ev.tick as usize).wrapping_mul(2_654_435_761)
                    ^ (ev.x as usize).wrapping_mul(224_682_251)
                    ^ (ev.y as usize).wrapping_mul(3_266_489_917);
                let base_life = self
                    .ensure_spri(&map.archive, ev.spri_tag)
                    .map_or(18.0, |entry| {
                        entry.variants[hash % entry.variants.len()]
                            .lifetime_ticks
                            .max(10) as f32
                    });
                let max_age = (base_life * 1.25).min(58.0);
                let age_f = age as f32 + alpha_clamped;
                if age_f <= max_age {
                    let ev_seed = ev.tick.wrapping_mul(0x9e37_79b9)
                        ^ (ev.x as u32).wrapping_mul(0x85eb_ca6b)
                        ^ (ev.y as u32).wrapping_mul(0xc2b2_ae35)
                        ^ (ev.z as u32).wrapping_mul(0x27d4_eb2d);
                    let scale = if ev.scale > 0 {
                        f32::from(ev.scale) / 256.0
                    } else {
                        1.0
                    };
                    doco_points.push(DocoContrailPoint {
                        world_pos,
                        tick: ev.tick,
                        age_f,
                        age_norm: (age_f / max_age).clamp(0.0, 1.0),
                        scale,
                        seed: ev_seed,
                    });
                }
                continue;
            }
            if let Some(frustum) = camera_frustum
                && !frustum.intersects_sphere(world_pos, 4.0)
            {
                continue;
            }
            let Some(entry) = self.ensure_spri(&map.archive, ev.spri_tag) else {
                last_tag_max_age = Some((ev.spri_tag, 0));
                continue;
            };
            last_tag_max_age = Some((ev.spri_tag, entry.max_contrail_age));
            if age >= entry.max_contrail_age {
                continue;
            }
            let hash = (ev.tick as usize).wrapping_mul(2_654_435_761)
                ^ (ev.x as usize).wrapping_mul(224_682_251)
                ^ (ev.y as usize).wrapping_mul(3_266_489_917);
            let variant = &entry.variants[hash % entry.variants.len()];
            let age_f = age as f32 + alpha_clamped;
            let Some((i0, i1, frac)) = sample_spri_variant_at_ticks(variant, age_f, true) else {
                continue;
            };
            let s0 = variant.scales.get(i0).copied().unwrap_or(1.0);
            let s1 = variant.scales.get(i1).copied().unwrap_or(s0);
            let kf_scale = s0 + (s1 - s0) * frac;
            if kf_scale <= 1e-4 {
                continue;
            }
            let c0 = variant.colors[i0];
            let c1 = variant.colors[i1];
            let tint = [
                (c0[0] + (c1[0] - c0[0]) * frac).clamp(0.0, 1.0),
                (c0[1] + (c1[1] - c0[1]) * frac).clamp(0.0, 1.0),
                (c0[2] + (c1[2] - c0[2]) * frac).clamp(0.0, 1.0),
                (c0[3] + (c1[3] - c0[3]) * frac).clamp(0.0, 1.0),
            ];
            if tint[3] <= 0.01 && tint[0] <= 0.01 && tint[1] <= 0.01 && tint[2] <= 0.01 {
                continue;
            }
            let img_idx = variant
                .layer_img_indices
                .get(i0)
                .copied()
                .unwrap_or(variant.img_idx);
            let base_size = variant
                .layer_base_sizes
                .get(i0)
                .copied()
                .unwrap_or(variant.base_size);
            let anchor = variant.layer_anchors.get(i0).copied().unwrap_or([0.5, 0.5]);
            let r0 = variant.rotations_rad.get(i0).copied().unwrap_or(0.0);
            let r1 = variant.rotations_rad.get(i1).copied().unwrap_or(r0);
            let rot_rad = -(r0 + (r1 - r0) * frac).rem_euclid(std::f32::consts::TAU);
            pending.push(ProjectilePendingSpri {
                pos: world_pos,
                img_idx,
                size: [base_size[0] * kf_scale, base_size[1] * kf_scale],
                anchor,
                rot_rad,
                tint,
            });
        }

        if tick_changed {
            self.scratch_seen_projs.clear();
        }
        for (proj_idx, p) in snapshot.projectiles.iter().enumerate() {
            if fire_enabled && p.spri_tag == Some(FourCC(*b"doco")) {
                let prev_p = prev_snapshot.and_then(|ps| {
                    let &pi = prev_proj_lookup.get(&p.object_index)?;
                    ps.projectiles.get(pi).filter(|pp| {
                        pp.proj_tag == p.proj_tag && pp.object_generation == p.object_generation
                    })
                });
                let world_pos =
                    interpolate_projectile_transform(&map.mesh.mesh, prev_p, p, alpha).pos;
                let dx = world_pos[0] - camera_target[0];
                let dz = world_pos[2] - camera_target[2];
                if dx * dx + dz * dz <= cull_radius_sq {
                    let world_vel = [
                        -(f32::from(p.vx) / 512.0) * 30.0,
                        (f32::from(p.vz) / 512.0) * 30.0,
                        (f32::from(p.vy) / 512.0) * 30.0,
                    ];
                    let scale = if p.scale > 0 {
                        f32::from(p.scale) / 256.0
                    } else {
                        1.0
                    };
                    doco_tips.push(DocoProjectileTip {
                        world_pos,
                        world_vel,
                        scale,
                        is_arrow: p.proj_tag == FourCC(*b"araf"),
                        is_shard: p.proj_tag == FourCC(*b"dwbp"),
                    });
                }
                continue;
            }
            if p.skmd_tag.is_some() {
                continue;
            }
            let Some(spri_id) = p.spri_tag else {
                continue;
            };
            if tick_changed {
                self.scratch_seen_projs.insert(p.object_index);
            }
            let birth_tick = match self.proj_birth_ticks.get(&p.object_index).copied() {
                Some((tag, bt)) if tag == p.proj_tag => bt,
                _ => {
                    self.proj_birth_ticks
                        .insert(p.object_index, (p.proj_tag, sim_tick));
                    sim_tick
                }
            };
            let prev_p = prev_snapshot.and_then(|ps| {
                let &pi = prev_proj_lookup.get(&p.object_index)?;
                ps.projectiles.get(pi).filter(|pp| {
                    pp.proj_tag == p.proj_tag && pp.object_generation == p.object_generation
                })
            });
            let world_pos = interpolate_projectile_transform(&map.mesh.mesh, prev_p, p, alpha).pos;
            let dx = world_pos[0] - camera_target[0];
            let dz = world_pos[2] - camera_target[2];
            if dx * dx + dz * dz > cull_radius_sq {
                continue;
            }
            let scale = if p.scale > 0 {
                f32::from(p.scale) / 256.0
            } else {
                1.0
            };
            if let Some(frustum) = camera_frustum
                && !frustum.intersects_sphere(world_pos, 4.0 * scale.max(1.0))
            {
                continue;
            }
            let Some(entry) = self.ensure_spri(&map.archive, spri_id) else {
                continue;
            };
            let variant = &entry.variants[proj_idx % entry.variants.len()];
            let age_f = sim_tick.saturating_sub(birth_tick) as f32 + alpha_clamped;
            let Some((i0, i1, frac)) = sample_spri_variant_at_ticks(variant, age_f, false) else {
                continue;
            };
            let s0 = variant.scales.get(i0).copied().unwrap_or(1.0);
            let s1 = variant.scales.get(i1).copied().unwrap_or(s0);
            let kf_scale = (s0 + (s1 - s0) * frac).max(0.0);
            if kf_scale <= 1e-4 {
                continue;
            }
            let c0 = variant.colors[i0];
            let c1 = variant.colors[i1];
            let tint = [
                (c0[0] + (c1[0] - c0[0]) * frac).clamp(0.0, 1.0),
                (c0[1] + (c1[1] - c0[1]) * frac).clamp(0.0, 1.0),
                (c0[2] + (c1[2] - c0[2]) * frac).clamp(0.0, 1.0),
                (c0[3] + (c1[3] - c0[3]) * frac).clamp(0.0, 1.0),
            ];
            let img_idx = variant
                .layer_img_indices
                .get(i0)
                .copied()
                .unwrap_or(variant.img_idx);
            let base_size = variant
                .layer_base_sizes
                .get(i0)
                .copied()
                .unwrap_or(variant.base_size);
            let anchor = variant.layer_anchors.get(i0).copied().unwrap_or([0.5, 0.5]);
            let r0 = variant.rotations_rad.get(i0).copied().unwrap_or(0.0);
            let r1 = variant.rotations_rad.get(i1).copied().unwrap_or(r0);
            let rot_rad = -(r0 + (r1 - r0) * frac).rem_euclid(std::f32::consts::TAU);
            pending.push(ProjectilePendingSpri {
                pos: world_pos,
                img_idx,
                size: [
                    base_size[0] * kf_scale * scale,
                    base_size[1] * kf_scale * scale,
                ],
                anchor,
                rot_rad,
                tint,
            });
        }
        if tick_changed {
            let seen = &self.scratch_seen_projs;
            self.proj_birth_ticks.retain(|k, _| seen.contains(k));
        }

        self.cached_fire_volumes.clear();
        if let Some(sink) = enhanced_fire
            && (!doco_points.is_empty() || !doco_tips.is_empty())
        {
            let vols_start = sink.volumes.len();
            collect_doco_contrail_enhanced(
                &doco_points,
                &doco_tips,
                contrail_scratch,
                sink.volumes,
            );
            self.cached_fire_volumes
                .extend_from_slice(&sink.volumes[vols_start..]);
        }
        self.scratch_doco_points = doco_points;
        self.scratch_doco_tips = doco_tips;

        self.flush_atlas(device, queue, billboard_renderer);
        let Some(atlas) = self.atlas.as_ref() else {
            self.scratch_pending = pending;
            self.instances_buf.clear();
            self.last_update_key = Some(dirty_key);
            return;
        };
        self.scratch_instances.clear();
        for item in pending.drain(..) {
            if let Some(frame) = atlas.frames.get(item.img_idx) {
                self.scratch_instances.push(
                    BillboardInstance {
                        position: item.pos,
                        flags: M3_BILLBOARD_FLAG_PREMULT_ADDITIVE,
                        size: item.size,
                        uv_min: frame.uv_min,
                        uv_max: frame.uv_max,
                        tint: item.tint,
                        anchor: item.anchor,
                        media: [item.rot_rad, 0.0, 0.0, 0.0],
                        shade_kpqr: [1.0, 0.0, 0.0, 0.0],
                        shade_xyz: [0.0; 4],
                    }
                    .with_layer(frame.layer)
                    .with_atlas_shard(frame.shard),
                );
            }
        }
        sort_billboards_back_to_front(&mut self.scratch_instances, camera_eye);
        self.scratch_pending = pending;
        let _ = billboard_renderer;
        self.instances_buf
            .upload(device, queue, &self.scratch_instances);
        self.last_update_key = Some(dirty_key);
        #[cfg(test)]
        {
            self.upload_count = self.upload_count.wrapping_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projectile_sprites_dirty_key_detects_contrail_and_projectile_changes() {
        let mut contrails = Vec::new();
        let s0 = summarize_contrails(&contrails);
        contrails.push(mandrake_m3_sim::projectiles::M3SpriteContrailEvent {
            tick: 1,
            x: 512,
            y: 512,
            z: 0,
            spri_tag: FourCC(*b"doco"),
            scale: 256,
        });
        let s1 = summarize_contrails(&contrails);
        assert_ne!(s0, s1);

        contrails[0].x = 1024;
        let s2 = summarize_contrails(&contrails);
        assert_ne!(s1, s2);
    }
}
