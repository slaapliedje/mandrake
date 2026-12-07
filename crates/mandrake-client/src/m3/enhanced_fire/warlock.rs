use std::f32::consts::TAU;

use mandrake_m3_render::{
    FireSparkInstance, FireVolumeInstance, LpgrGroup, VOLUME_KIND_FLAME_CROWN,
    VOLUME_KIND_MAGIC_BLAST,
};

use crate::fire_fx::{hash_f32, smoothstep_f32};

struct MagicPlumeProfile {
    r_mult: f32,
    spread_mult: f32,
    ax: f32,
    ay: f32,
    age_mult: f32,
    elev_min: f32,
    elev_span: f32,
    rise_mult: f32,
}

const PLUME_PROFILES: [MagicPlumeProfile; 7] = [
    MagicPlumeProfile {
        r_mult: 0.60,
        spread_mult: 0.44,
        ax: 0.96,
        ay: 1.26,
        age_mult: 1.04,
        elev_min: 0.56,
        elev_span: 0.36,
        rise_mult: 0.92,
    },
    MagicPlumeProfile {
        r_mult: 0.50,
        spread_mult: 0.56,
        ax: 0.90,
        ay: 1.32,
        age_mult: 1.08,
        elev_min: 0.48,
        elev_span: 0.38,
        rise_mult: 1.05,
    },
    MagicPlumeProfile {
        r_mult: 0.58,
        spread_mult: 0.72,
        ax: 1.10,
        ay: 1.04,
        age_mult: 1.06,
        elev_min: 0.06,
        elev_span: 0.24,
        rise_mult: 0.46,
    },
    MagicPlumeProfile {
        r_mult: 0.54,
        spread_mult: 0.82,
        ax: 0.98,
        ay: 1.14,
        age_mult: 1.10,
        elev_min: 0.14,
        elev_span: 0.26,
        rise_mult: 0.56,
    },
    MagicPlumeProfile {
        r_mult: 0.48,
        spread_mult: 0.92,
        ax: 1.12,
        ay: 1.00,
        age_mult: 1.14,
        elev_min: 0.04,
        elev_span: 0.22,
        rise_mult: 0.42,
    },
    MagicPlumeProfile {
        r_mult: 0.44,
        spread_mult: 1.00,
        ax: 0.94,
        ay: 1.18,
        age_mult: 1.18,
        elev_min: 0.18,
        elev_span: 0.28,
        rise_mult: 0.62,
    },
    MagicPlumeProfile {
        r_mult: 0.38,
        spread_mult: 1.08,
        ax: 1.06,
        ay: 1.10,
        age_mult: 1.22,
        elev_min: 0.08,
        elev_span: 0.26,
        rise_mult: 0.50,
    },
];

#[allow(clippy::too_many_arguments)]
fn emit_warlock_fire_globs(
    origin: [f32; 3],
    blast_age: f32,
    arc_ticks: f32,
    size_scale: f32,
    is_full_warlock: bool,
    seed: u32,
    fade: f32,
    sparks: &mut Vec<FireSparkInstance>,
) {
    if fade <= 1e-3 || blast_age >= 0.98 {
        return;
    }
    let glob_count = if is_full_warlock { 20usize } else { 8usize };
    let ember_count = if is_full_warlock { 14usize } else { 6usize };
    let max_r = if is_full_warlock {
        2.55 * size_scale
    } else {
        1.20 * size_scale
    };
    let t = blast_age * (arc_ticks / 30.0);
    let drag_k = 1.15f32;
    let gravity = 7.2f32;
    let spawn_in = smoothstep_f32(0.0, 0.04, blast_age);

    let eval_arc = |dir_x: f32, dir_z: f32, h_spd: f32, v_spd: f32, t_eval: f32| {
        let drag = (-t_eval * drag_k).exp();
        let disp_t = (1.0 - drag) / drag_k;
        let x = origin[0] + dir_x * h_spd * disp_t;
        let y = (origin[1] + 0.16 + v_spd * disp_t - 0.5 * gravity * t_eval * t_eval)
            .max(origin[1] + 0.05);
        let z = origin[2] + dir_z * h_spd * disp_t;
        let vx = dir_x * h_spd * drag;
        let vy = v_spd * drag - gravity * t_eval;
        let vz = dir_z * h_spd * drag;
        ([x, y, z], [vx, vy, vz])
    };

    for i in 0..glob_count {
        let s0 = seed.wrapping_add((i as u32 + 1).wrapping_mul(11_471));
        let az = (i as f32) * (TAU / glob_count as f32)
            + (hash_f32(s0 ^ 1) - 0.5) * (TAU / glob_count as f32) * 0.75
            + hash_f32(seed ^ 0x55aa) * TAU;
        let elev = 0.24 + hash_f32(s0 ^ 2) * 0.68;
        let h_spd = (max_r / 0.48) * (0.74 + hash_f32(s0 ^ 3) * 0.48);
        let v_spd = h_spd * elev.tan().clamp(0.28, 1.18);
        let dir_x = az.cos();
        let dir_z = az.sin();

        let life = (1.0 - blast_age / (0.64 + hash_f32(s0 ^ 4) * 0.34)).clamp(0.0, 1.0);
        if life <= 0.01 {
            continue;
        }
        let (pos, vel) = eval_arc(dir_x, dir_z, h_spd, v_spd, t);
        let glob_size = (0.155 + hash_f32(s0 ^ 5) * 0.095)
            * if is_full_warlock { 1.0 } else { 0.60 }
            * (0.52 + 0.56 * life);
        let temp = (0.24 + life * 0.74).clamp(0.18, 0.98);
        let alpha = spawn_in * life.powf(0.75) * fade * 0.96;
        sparks.push(FireSparkInstance {
            pos_size: [pos[0], pos[1], pos[2], glob_size],
            vel_temp: [vel[0], vel[1], vel[2], temp],
            alpha_stretch: [alpha, 0.10, hash_f32(s0 ^ 6), 1.0],
        });

        if i < ember_count && t > 0.025 {
            let t_trail = (t - (0.045 + hash_f32(s0 ^ 7) * 0.045)).max(0.0);
            let (mut epos, evel) = eval_arc(dir_x, dir_z, h_spd * 0.94, v_spd * 0.96, t_trail);
            let jitter_r = 0.08 + blast_age * 0.16;
            epos[0] += (hash_f32(s0 ^ 8) - 0.5) * jitter_r;
            epos[1] += 0.04 + hash_f32(s0 ^ 9) * 0.10;
            epos[2] += (hash_f32(s0 ^ 10) - 0.5) * jitter_r;
            let ember_alpha = spawn_in * life.powf(0.95) * fade * 0.95;
            sparks.push(FireSparkInstance {
                pos_size: [
                    epos[0],
                    epos[1],
                    epos[2],
                    (0.028 + hash_f32(s0 ^ 11) * 0.018) * if is_full_warlock { 1.0 } else { 0.75 },
                ],
                vel_temp: [
                    evel[0] * 0.72,
                    evel[1] * 0.72 + 0.45,
                    evel[2] * 0.72,
                    (temp * 0.92).clamp(0.22, 0.96),
                ],
                alpha_stretch: [ember_alpha, 0.48, hash_f32(s0 ^ 12), 0.0],
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_warlock_magic_blast(
    group: &LpgrGroup,
    origin_world: [f32; 3],
    scale_factor: f32,
    group_age: f32,
    alpha: f32,
    seed_u32: u32,
    seed_f: f32,
    fade: f32,
    volumes: &mut Vec<FireVolumeInstance>,
    sparks: &mut Vec<FireSparkInstance>,
) {
    let is_full_warlock = group.def.scale_base >= 1000 || scale_factor >= 3.0;
    let elapsed_ticks = ((group.total_ticks as f32 - 1.0) + alpha.clamp(0.0, 1.0)).max(0.0);
    let arc_ticks = if is_full_warlock { 25.0 } else { 18.0 };
    let blast_age = (elapsed_ticks / arc_ticks)
        .max(group_age * 1.04)
        .clamp(0.0, 1.0);
    let size_scale = if is_full_warlock {
        (0.95 + (scale_factor - 3.0) * 0.03).clamp(0.95, 1.15)
    } else {
        (0.46 + scale_factor * 0.14).clamp(0.42, 0.72)
    };

    if fade > 1e-4 && blast_age < 0.98 {
        let expand = blast_age.powf(0.46);
        let core_r = (0.46 + 1.18 * expand) * size_scale;
        let hero_y = origin_world[1] + (0.14 + blast_age * 0.38) * size_scale;
        let hero_ax = 0.94 + hash_f32(seed_u32 ^ 0x1111) * 0.14;
        let hero_az = 0.94 + hash_f32(seed_u32 ^ 0x2222) * 0.14;
        let hero_ay = 0.84 + blast_age * 0.30;

        volumes.push(FireVolumeInstance {
            center_kind: [
                origin_world[0],
                hero_y,
                origin_world[2],
                VOLUME_KIND_MAGIC_BLAST,
            ],
            extents_age: [
                core_r * hero_ax,
                core_r * hero_ay,
                core_r * hero_az,
                blast_age,
            ],
            lean_seed: [0.0, 1.0, 0.0, seed_f],
            params: [1.85, 1.0, 1.08, fade],
        });

        let spread_growth = blast_age.powf(0.50);
        for (pi, prof) in PLUME_PROFILES.iter().enumerate() {
            let s0 = seed_u32.wrapping_add((pi as u32 + 1) * 2311);
            let l_age =
                (blast_age * prof.age_mult * (1.0 + hash_f32(s0 ^ 4) * 0.06)).clamp(0.0, 1.0);
            if l_age >= 0.97 {
                continue;
            }
            let az = seed_f * TAU + (pi as f32) * (TAU / 5.0) + (hash_f32(s0 ^ 1) - 0.5) * 0.75;
            let elev = prof.elev_min + hash_f32(s0 ^ 2) * prof.elev_span;
            let lr = core_r * prof.r_mult * (0.88 + hash_f32(s0 ^ 3) * 0.26);
            let dist = (0.28 + 0.98 * spread_growth)
                * prof.spread_mult
                * size_scale
                * (0.86 + hash_f32(s0 ^ 6) * 0.28);
            let az_aspect = 0.90 + hash_f32(s0 ^ 7) * 0.22;
            let dx = az.cos() * elev.cos();
            let dy = elev.sin();
            let dz = az.sin() * elev.cos();
            volumes.push(FireVolumeInstance {
                center_kind: [
                    origin_world[0] + dx * dist,
                    hero_y + dy * dist * 0.66 + blast_age * 0.34 * prof.rise_mult * size_scale,
                    origin_world[2] + dz * dist,
                    VOLUME_KIND_MAGIC_BLAST,
                ],
                extents_age: [lr * prof.ax, lr * prof.ay, lr * az_aspect, l_age],
                lean_seed: [dx * 0.85, dy * 0.85 + 0.55, dz * 0.85, hash_f32(s0 ^ 5)],
                params: [
                    1.38 * (0.86 + prof.r_mult * 0.30),
                    0.35,
                    1.00 + prof.r_mult * 0.10,
                    fade * (0.82 + prof.r_mult * 0.26).min(0.95),
                ],
            });
        }
    }

    if is_full_warlock && fade > 1e-4 {
        let crown_age = (elapsed_ticks / 22.0).max(group_age * 1.06).clamp(0.0, 1.0);
        if crown_age < 0.99 {
            let ring_radius = 0.28 + crown_age.powf(0.82) * 1.87;
            let band_thickness = 0.28 - crown_age * 0.06;
            let crown_height = (1.06 + crown_age * 0.14) * size_scale.clamp(0.95, 1.10);
            let skirt = 0.16;
            let box_h = crown_height + skirt;
            let flare_out = 0.26;
            let box_r = ring_radius + flare_out + band_thickness * 1.50 + 0.12;
            let crown_in = smoothstep_f32(0.0, 0.08, crown_age);
            let crown_out = (1.0 - smoothstep_f32(0.28, 0.98, crown_age)).powf(1.25);
            let crown_fade = fade * crown_in * crown_out;
            if crown_fade > 1e-4 {
                volumes.push(FireVolumeInstance {
                    center_kind: [
                        origin_world[0],
                        origin_world[1] - skirt,
                        origin_world[2],
                        VOLUME_KIND_FLAME_CROWN,
                    ],
                    extents_age: [box_r, box_h, box_r, crown_age],
                    lean_seed: [ring_radius, band_thickness, skirt / box_h, seed_f],
                    params: [1.50, 0.78, flare_out, crown_fade],
                });
            }
        }
    }

    emit_warlock_fire_globs(
        origin_world,
        blast_age,
        arc_ticks,
        size_scale,
        is_full_warlock,
        seed_u32,
        fade,
        sparks,
    );
}
