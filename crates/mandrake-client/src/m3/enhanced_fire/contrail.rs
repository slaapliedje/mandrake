use std::f32::consts::TAU;

use mandrake_m3_render::{FireVolumeInstance, VOLUME_KIND_RIBBON, VOLUME_KIND_SMOKE};

use crate::fire_fx::{add3, dot3, hash_f32, len3, lerp3, normalize3, scale3, smoothstep_f32, sub3};

pub(in crate::m3) struct DocoContrailPoint {
    pub(in crate::m3) world_pos: [f32; 3],
    pub(in crate::m3) tick: u32,
    pub(in crate::m3) age_f: f32,
    pub(in crate::m3) age_norm: f32,
    pub(in crate::m3) scale: f32,
    pub(in crate::m3) seed: u32,
}

pub(in crate::m3) struct DocoProjectileTip {
    pub(in crate::m3) world_pos: [f32; 3],
    pub(in crate::m3) world_vel: [f32; 3],
    pub(in crate::m3) scale: f32,
    pub(in crate::m3) is_arrow: bool,
    pub(in crate::m3) is_shard: bool,
}

#[derive(Default)]
pub(in crate::m3) struct ContrailScratch {
    order: Vec<usize>,
    next_older: Vec<Option<usize>>,
    has_younger: Vec<bool>,
    pt_tip_idx: Vec<Option<usize>>,
    incoming_dir: Vec<Option<[f32; 3]>>,
    tip_first_pt: Vec<Option<usize>>,
    tip_tail_dirs: Vec<([f32; 3], f32)>,
    emitted_chain_start: Vec<bool>,
}

impl ContrailScratch {
    #[cfg(test)]
    pub(super) fn buffer_ptrs(&self) -> [usize; 8] {
        [
            self.order.as_ptr() as usize,
            self.next_older.as_ptr() as usize,
            self.has_younger.as_ptr() as usize,
            self.pt_tip_idx.as_ptr() as usize,
            self.incoming_dir.as_ptr() as usize,
            self.tip_first_pt.as_ptr() as usize,
            self.tip_tail_dirs.as_ptr() as usize,
            self.emitted_chain_start.as_ptr() as usize,
        ]
    }
}

fn doco_ribbon_pos(pt: &DocoContrailPoint) -> [f32; 3] {
    let age_sec = pt.age_f / 30.0;
    [
        pt.world_pos[0],
        pt.world_pos[1] + age_sec * 0.22,
        pt.world_pos[2],
    ]
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_flame_ribbon_segment(
    pos_a: [f32; 3],
    pos_b: [f32; 3],
    age_start: f32,
    age_end: f32,
    radius_base: f32,
    intensity: f32,
    heat_scale: f32,
    fade: f32,
    volumes: &mut Vec<FireVolumeInstance>,
) {
    if fade <= 1e-4 || age_start >= 0.995 {
        return;
    }
    let seg = sub3(pos_b, pos_a);
    let seg_len = len3(seg);
    if seg_len < 1e-3 {
        return;
    }
    let seg_dir = scale3(seg, seg_len.recip());
    let center = lerp3(pos_a, pos_b, 0.5);
    let half_seg = scale3(seg, 0.5);

    let is_nose = age_start <= 0.001;
    let overlap_w = (seg_len * 0.34).min(0.085);
    let pad_along = if is_nose {
        (radius_base * 1.25).max(overlap_w)
    } else {
        overlap_w
    };
    let bound_r = radius_base * 2.75;
    let mut ext = [0.0f32; 3];
    for k in 0..3 {
        let perp_proj = (1.0 - seg_dir[k] * seg_dir[k]).max(0.0).sqrt();
        ext[k] = half_seg[k].abs() + seg_dir[k].abs() * pad_along + bound_r * perp_proj + 0.02;
    }

    volumes.push(FireVolumeInstance {
        center_kind: [center[0], center[1], center[2], VOLUME_KIND_RIBBON],
        extents_age: [ext[0], ext[1], ext[2], age_start.clamp(0.0, 1.0)],
        lean_seed: [
            half_seg[0],
            half_seg[1],
            half_seg[2],
            age_end.clamp(age_start.clamp(0.0, 1.0), 1.0),
        ],
        params: [intensity, radius_base, heat_scale, fade.clamp(0.0, 1.0)],
    });
}

#[derive(Clone, Copy)]
struct DocoRibbonStyle {
    flame_max_age: f32,
    radius_base: f32,
    intensity: f32,
    heat_scale: f32,
    min_nose_len: f32,
    smoke_start: f32,
    smoke_radius_mult: f32,
    smoke_opacity_mult: f32,
}

fn doco_style_for_tip(tip: Option<&DocoProjectileTip>, scale: f32) -> DocoRibbonStyle {
    if let Some(t) = tip {
        if t.is_arrow {
            DocoRibbonStyle {
                flame_max_age: 0.38,
                radius_base: 0.074 * scale,
                intensity: 2.15,
                heat_scale: 1.06,
                min_nose_len: 0.26 * scale,
                smoke_start: 0.16,
                smoke_radius_mult: 0.80,
                smoke_opacity_mult: 0.90,
            }
        } else if t.is_shard {
            DocoRibbonStyle {
                flame_max_age: 0.44,
                radius_base: 0.105 * scale,
                intensity: 2.15,
                heat_scale: 1.05,
                min_nose_len: 0.35 * scale,
                smoke_start: 0.18,
                smoke_radius_mult: 0.92,
                smoke_opacity_mult: 0.96,
            }
        } else {
            DocoRibbonStyle {
                flame_max_age: 0.48,
                radius_base: 0.105 * scale,
                intensity: 2.20,
                heat_scale: 1.06,
                min_nose_len: 0.38 * scale,
                smoke_start: 0.16,
                smoke_radius_mult: 1.08,
                smoke_opacity_mult: 1.35,
            }
        }
    } else {
        DocoRibbonStyle {
            flame_max_age: 0.46,
            radius_base: 0.100 * scale,
            intensity: 2.05,
            heat_scale: 1.04,
            min_nose_len: 0.28 * scale,
            smoke_start: 0.16,
            smoke_radius_mult: 1.02,
            smoke_opacity_mult: 1.22,
        }
    }
}

pub(in crate::m3) fn collect_doco_contrail_enhanced(
    points: &[DocoContrailPoint],
    tips: &[DocoProjectileTip],
    scratch: &mut ContrailScratch,
    volumes: &mut Vec<FireVolumeInstance>,
) {
    let n_pts = points.len();
    scratch.order.clear();
    scratch.order.extend(0..n_pts);
    scratch.order.sort_by(|&a, &b| {
        points[b]
            .tick
            .cmp(&points[a].tick)
            .then_with(|| points[a].age_f.total_cmp(&points[b].age_f))
            .then_with(|| points[a].seed.cmp(&points[b].seed))
    });

    scratch.next_older.clear();
    scratch.next_older.resize(n_pts, None);
    scratch.has_younger.clear();
    scratch.has_younger.resize(n_pts, false);
    scratch.pt_tip_idx.clear();
    scratch.pt_tip_idx.resize(n_pts, None);
    scratch.incoming_dir.clear();
    scratch.incoming_dir.resize(n_pts, None);
    scratch.tip_first_pt.clear();
    scratch.tip_first_pt.resize(tips.len(), None);
    scratch.tip_tail_dirs.clear();
    scratch.tip_tail_dirs.extend(tips.iter().map(|tip| {
        let speed = len3(tip.world_vel);
        let tail_dir = if speed > 0.30 {
            let buoyancy = if tip.is_shard {
                (0.55 / (speed + 0.4)).clamp(0.16, 0.72)
            } else {
                0.14
            };
            normalize3(
                [
                    -tip.world_vel[0] / speed,
                    -tip.world_vel[1] / speed + buoyancy,
                    -tip.world_vel[2] / speed,
                ],
                [0.0, 1.0, 0.0],
            )
        } else {
            [0.0, 1.0, 0.0]
        };
        (tail_dir, speed)
    }));

    for (ti, tip) in tips.iter().enumerate() {
        let (tail_dir, speed) = scratch.tip_tail_dirs[ti];
        let max_d = (speed * 0.14).clamp(0.45, 1.45);
        let mut best_idx = None;
        let mut best_score = f32::MAX;
        for &pi in &scratch.order {
            if scratch.has_younger[pi] || points[pi].age_f > 3.5 {
                continue;
            }
            let d = sub3(points[pi].world_pos, tip.world_pos);
            let dist = len3(d);
            if dist > max_d {
                continue;
            }
            let mut align_pen = 0.0;
            if speed > 0.6 && dist > 0.06 {
                let align = dot3(scale3(d, dist.recip()), tail_dir);
                if align < -0.25 {
                    continue;
                }
                align_pen = (1.0 - align) * 0.42;
            }
            let score = dist + points[pi].age_f * 0.18 + align_pen;
            if score < best_score {
                best_score = score;
                best_idx = Some(pi);
            }
        }
        if let Some(pi) = best_idx {
            scratch.tip_first_pt[ti] = Some(pi);
            scratch.has_younger[pi] = true;
            scratch.pt_tip_idx[pi] = Some(ti);
            scratch.incoming_dir[pi] = Some(tail_dir);
        }
    }

    let mut win_start = 0usize;
    let mut win_end = 0usize;
    for pos_i in 0..n_pts {
        let i = scratch.order[pos_i];
        let pt_i = &points[i];
        let tick_i = pt_i.tick;
        if win_start <= pos_i {
            win_start = pos_i + 1;
        }
        while win_start < n_pts && points[scratch.order[win_start]].tick >= tick_i {
            win_start += 1;
        }
        if win_end < win_start {
            win_end = win_start;
        }
        let min_tick = tick_i.saturating_sub(3);
        while win_end < n_pts && points[scratch.order[win_end]].tick >= min_tick {
            win_end += 1;
        }

        let in_dir = scratch.incoming_dir[i];
        let mut best_j = None;
        let mut best_score = f32::MAX;
        for &j in &scratch.order[win_start..win_end] {
            if scratch.has_younger[j] {
                continue;
            }
            let tick_diff = tick_i - points[j].tick;
            let d = sub3(points[j].world_pos, pt_i.world_pos);
            let dist = len3(d);
            let max_step = 0.95 * (tick_diff as f32);
            if dist > max_step {
                continue;
            }
            let mut align_pen = 0.0;
            if let Some(dir_in) = in_dir
                && dist > 0.04
            {
                let align = dot3(scale3(d, dist.recip()), dir_in);
                if align < -0.10 {
                    continue;
                }
                align_pen = (1.0 - align) * 0.48;
            }
            let score = dist + (tick_diff as f32 - 1.0) * 0.35 + align_pen;
            if score < best_score {
                best_score = score;
                best_j = Some(j);
            }
        }
        if let Some(j) = best_j {
            scratch.next_older[i] = Some(j);
            scratch.has_younger[j] = true;
            scratch.pt_tip_idx[j] = scratch.pt_tip_idx[i];
            let d = sub3(points[j].world_pos, pt_i.world_pos);
            let dist = len3(d);
            scratch.incoming_dir[j] = if dist > 0.03 {
                Some(scale3(d, dist.recip()))
            } else {
                in_dir
            };
        }
    }

    scratch.emitted_chain_start.clear();
    scratch.emitted_chain_start.resize(n_pts, false);
    for (ti, tip) in tips.iter().enumerate() {
        let (tail_dir, _speed) = scratch.tip_tail_dirs[ti];
        let scale = tip.scale.clamp(0.55, 1.5);
        let style = doco_style_for_tip(Some(tip), scale);
        let nose_back = if tip.is_shard {
            0.0
        } else if tip.is_arrow {
            style.radius_base * 0.45
        } else {
            // Start cleanly at the bottle neck wake so the green glass bottle stays crisp in front.
            0.115 * scale
        };
        let nose_start = [
            tip.world_pos[0] + tail_dir[0] * nose_back,
            tip.world_pos[1] + tail_dir[1] * nose_back + 0.018,
            tip.world_pos[2] + tail_dir[2] * nose_back,
        ];

        let mut cur_pos = nose_start;
        let mut cur_age = 0.0f32;
        let mut cur_pt = scratch.tip_first_pt[ti];
        let mut total_emitted_len = 0.0f32;

        while let Some(pi) = cur_pt {
            scratch.emitted_chain_start[pi] = true;
            let pt = &points[pi];
            let p_pos = doco_ribbon_pos(pt);
            let p_age = pt.age_norm;

            // Skip a contrail point that lies too close to or ahead of the nose anchor.
            let step = sub3(p_pos, cur_pos);
            let step_len = len3(step);
            if cur_age <= 1e-4 && (step_len < 0.045 || dot3(step, tail_dir) < 0.02) {
                cur_pt = scratch.next_older[pi];
                continue;
            }

            if p_age >= style.flame_max_age {
                if cur_age < style.flame_max_age {
                    let frac = ((style.flame_max_age - cur_age) / (p_age - cur_age).max(1e-4))
                        .clamp(0.0, 1.0);
                    let clip_pos = lerp3(cur_pos, p_pos, frac);
                    let u0 = (cur_age / style.flame_max_age).clamp(0.0, 1.0);
                    push_flame_ribbon_segment(
                        cur_pos,
                        clip_pos,
                        u0,
                        1.0,
                        style.radius_base,
                        style.intensity,
                        style.heat_scale,
                        1.0,
                        volumes,
                    );
                    total_emitted_len += len3(sub3(clip_pos, cur_pos));
                }
                break;
            }

            if step_len >= 0.025 {
                let u0 = (cur_age / style.flame_max_age).clamp(0.0, 1.0);
                let u1 = (p_age / style.flame_max_age).clamp(u0, 1.0);
                push_flame_ribbon_segment(
                    cur_pos,
                    p_pos,
                    u0,
                    u1,
                    style.radius_base,
                    style.intensity,
                    style.heat_scale,
                    1.0,
                    volumes,
                );
                total_emitted_len += step_len;
                cur_pos = p_pos;
                cur_age = p_age;
            }
            cur_pt = scratch.next_older[pi];
        }

        // Ensure newly-thrown bottles and slow/resting burning shards always show a lively burning-rag flame.
        if total_emitted_len < style.min_nose_len && cur_age < style.flame_max_age {
            let rem = (style.min_nose_len - total_emitted_len).max(0.14 * scale);
            let end_pos = add3(cur_pos, scale3(tail_dir, rem));
            let u0 = (cur_age / style.flame_max_age).clamp(0.0, 1.0);
            push_flame_ribbon_segment(
                cur_pos,
                end_pos,
                u0,
                1.0,
                style.radius_base,
                style.intensity,
                style.heat_scale,
                1.0,
                volumes,
            );
        }
    }

    for &start_i in &scratch.order {
        if scratch.has_younger[start_i] || scratch.emitted_chain_start[start_i] {
            continue;
        }
        let scale = points[start_i].scale.clamp(0.55, 1.45);
        let style = doco_style_for_tip(None, scale);
        if points[start_i].age_norm >= style.flame_max_age {
            continue;
        }

        let mut cur_i = start_i;
        let mut emitted_any = false;
        while let Some(next_i) = scratch.next_older[cur_i] {
            let a_pt = &points[cur_i];
            let b_pt = &points[next_i];
            if a_pt.age_norm >= style.flame_max_age {
                break;
            }
            let pos_a = doco_ribbon_pos(a_pt);
            let pos_b = doco_ribbon_pos(b_pt);
            let u0 = (a_pt.age_norm / style.flame_max_age).clamp(0.0, 1.0);
            let fade = 1.0 - smoothstep_f32(0.72, 0.99, u0);
            if b_pt.age_norm >= style.flame_max_age {
                let frac = ((style.flame_max_age - a_pt.age_norm)
                    / (b_pt.age_norm - a_pt.age_norm).max(1e-4))
                .clamp(0.0, 1.0);
                let clip_b = lerp3(pos_a, pos_b, frac);
                push_flame_ribbon_segment(
                    pos_a,
                    clip_b,
                    u0.max(0.01),
                    1.0,
                    style.radius_base,
                    style.intensity,
                    style.heat_scale,
                    fade,
                    volumes,
                );
                emitted_any = true;
                break;
            }
            let u1 = (b_pt.age_norm / style.flame_max_age).clamp(u0, 1.0);
            if len3(sub3(pos_b, pos_a)) >= 0.025 {
                push_flame_ribbon_segment(
                    pos_a,
                    pos_b,
                    u0.max(0.01),
                    u1,
                    style.radius_base,
                    style.intensity,
                    style.heat_scale,
                    fade,
                    volumes,
                );
                emitted_any = true;
            }
            cur_i = next_i;
        }

        if !emitted_any {
            let pt = &points[start_i];
            let u0 = (pt.age_norm / style.flame_max_age).clamp(0.01, 1.0);
            let fade = 1.0 - smoothstep_f32(0.70, 0.99, u0);
            let pos_a = doco_ribbon_pos(pt);
            let dir = scratch.incoming_dir[start_i].unwrap_or([0.0, 1.0, 0.0]);
            let pos_b = add3(pos_a, scale3(dir, 0.18 * scale));
            push_flame_ribbon_segment(
                pos_a,
                pos_b,
                u0,
                1.0,
                style.radius_base * 0.90,
                style.intensity,
                style.heat_scale,
                fade,
                volumes,
            );
        }
    }

    for (idx, pt) in points.iter().enumerate() {
        let tip_ref = scratch.pt_tip_idx[idx].map(|ti| &tips[ti]);
        let scale = pt.scale.clamp(0.55, 1.45);
        let style = doco_style_for_tip(tip_ref, scale);
        if pt.age_norm < style.smoke_start {
            continue;
        }
        let smoke_t =
            ((pt.age_norm - style.smoke_start) / (0.95 - style.smoke_start)).clamp(0.0, 1.0);
        if smoke_t >= 0.98 {
            continue;
        }

        let best_tail = if let Some(next_i) = scratch.next_older[idx] {
            normalize3(
                sub3(points[next_i].world_pos, pt.world_pos),
                scratch.incoming_dir[idx].unwrap_or([0.0, 1.0, 0.0]),
            )
        } else {
            scratch.incoming_dir[idx].unwrap_or([0.0, 1.0, 0.0])
        };

        let ps = pt.seed;
        let age_sec = pt.age_f / 30.0;
        let drift_ang = hash_f32(ps ^ 0x1111_2222) * TAU;
        let lat_mag = (0.016 + smoke_t * 0.14) * (0.35 + 0.65 * hash_f32(ps ^ 0x2222_3333));
        let rise_y = age_sec * (0.28 + hash_f32(ps ^ 0x3333_4444) * 0.28);
        let p_world = [
            pt.world_pos[0] + drift_ang.cos() * lat_mag,
            pt.world_pos[1] + rise_y,
            pt.world_pos[2] + drift_ang.sin() * lat_mag,
        ];

        let fade_in = smoothstep_f32(0.0, 0.20, smoke_t);
        let u_sz = hash_f32(ps ^ 0x6666_7777);
        let size_var = 0.68 + u_sz * u_sz * 0.72;
        let smoke_r = (0.115 + smoke_t * 0.22) * size_var * scale * style.smoke_radius_mult;
        let aspect_y = 0.86 + hash_f32(ps ^ 0x7777_8888) * 0.42 + smoke_t * 0.22;
        let ex = smoke_r * (0.94 + 0.62 * best_tail[0].abs());
        let ey = smoke_r * (aspect_y + 0.40 * best_tail[1].abs());
        let ez = smoke_r * (0.94 + 0.62 * best_tail[2].abs());
        let shear_x = best_tail[0] * 0.42 + (hash_f32(ps ^ 0x8888_9999) - 0.5) * 0.42;
        let shear_z = best_tail[2] * 0.42 + (hash_f32(ps ^ 0x9999_aaaa) - 0.5) * 0.42;
        let soot_shade = 0.86 + hash_f32(ps ^ 0xaaaa_bbbb) * 0.36;
        let opacity =
            (0.42 + hash_f32(ps ^ 0xbbbb_cccc) * 0.18) * fade_in * style.smoke_opacity_mult;
        let under_heat = (1.0 - smoke_t * 3.4).clamp(0.0, 1.0) * 0.95;
        volumes.push(FireVolumeInstance {
            center_kind: [p_world[0], p_world[1], p_world[2], VOLUME_KIND_SMOKE],
            extents_age: [ex, ey, ez, smoke_t],
            lean_seed: [shear_x, 0.0, shear_z, hash_f32(ps ^ 0xcccc_dddd)],
            params: [soot_shade, opacity, under_heat, 1.0],
        });
    }
}
