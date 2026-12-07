use std::f32::consts::{PI, TAU};

use mandrake_common::FourCC;
use mandrake_m3_render::{
    EnhancedFireKind, FireSparkInstance, FireVolumeInstance, GroundFireCardInstance, LpgrGroup,
    LpgrGroupState, SpriDef, VOLUME_KIND_EXPLOSION, VOLUME_KIND_FIREBALL, VOLUME_KIND_FLAME,
    VOLUME_KIND_MAGIC_BLAST, VOLUME_KIND_SMOKE, classify_fire_sprite,
};

use crate::fire_fx::{add3, hash_f32, len3, normalize3, scale3, smoothstep_f32};

use super::super::skmd::m3_fixed_f32_to_world;
use super::contrail::push_flame_ribbon_segment;
use super::warlock::emit_warlock_magic_blast;
use super::{
    AirborneFireBrand, FireballMotion, GroundFireMotionState, emit_rising_embers,
    interp_particle_world,
};

struct ExplosionLobeProfile {
    r_mult: f32,
    spread_mult: f32,
    ax: f32,
    ay: f32,
    age_mult: f32,
}

// Varied-scale asymmetric satellite billows whose age_mult >= 1.04 ensures every lobe
// finishes fading to zero smoothly before the parent group expires.
const EXPLOSION_LOBE_PROFILES: [ExplosionLobeProfile; 5] = [
    ExplosionLobeProfile {
        r_mult: 0.64,
        spread_mult: 0.38,
        ax: 1.12,
        ay: 0.90,
        age_mult: 1.04,
    },
    ExplosionLobeProfile {
        r_mult: 0.54,
        spread_mult: 0.44,
        ax: 0.90,
        ay: 1.24,
        age_mult: 1.08,
    },
    ExplosionLobeProfile {
        r_mult: 0.42,
        spread_mult: 0.54,
        ax: 1.06,
        ay: 0.98,
        age_mult: 1.14,
    },
    ExplosionLobeProfile {
        r_mult: 0.36,
        spread_mult: 0.60,
        ax: 0.94,
        ay: 1.08,
        age_mult: 1.20,
    },
    ExplosionLobeProfile {
        r_mult: 0.27,
        spread_mult: 0.68,
        ax: 1.10,
        ay: 0.88,
        age_mult: 1.28,
    },
];

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_explosion_sparks(
    origin: [f32; 3],
    blast_radius: f32,
    radius_scale: f32,
    age_norm: f32,
    count: usize,
    seed: u32,
    fade: f32,
    sparks: &mut Vec<FireSparkInstance>,
) {
    if fade <= 1e-3 || age_norm >= 0.98 {
        return;
    }
    let t = age_norm * 1.25;
    let eff_radius = blast_radius * radius_scale;
    // Scale gravity with radius_scale so tighter bursts keep a lively ballistic arc instead of dropping straight into the ground.
    let gravity = 5.4 * radius_scale.clamp(0.45, 1.0);
    let drag = (-t * 1.35).exp();
    for i in 0..count {
        let s0 = seed.wrapping_add((i as u32).wrapping_mul(10_472));
        let az = hash_f32(s0 ^ 1) * TAU;
        let elev = 0.12 + hash_f32(s0 ^ 2) * 1.22;
        let speed = eff_radius * (1.8 + hash_f32(s0 ^ 3) * 2.6);
        let dir = [az.cos() * elev.cos(), elev.sin(), az.sin() * elev.cos()];
        let disp_t = (1.0 - drag) / 1.35;
        let x = origin[0] + dir[0] * speed * disp_t;
        let y = (origin[1] + 0.18 * radius_scale + dir[1] * speed * disp_t - 0.5 * gravity * t * t)
            .max(origin[1] - 0.08);
        let z = origin[2] + dir[2] * speed * disp_t;

        let vx = dir[0] * speed * drag;
        let vy = dir[1] * speed * drag - gravity * t;
        let vz = dir[2] * speed * drag;

        let life = (1.0 - age_norm / (0.55 + hash_f32(s0 ^ 4) * 0.55)).clamp(0.0, 1.0);
        if life <= 0.01 {
            continue;
        }
        let temp = (life * 0.9 + 0.1).clamp(0.1, 1.0);
        let alpha = life.powf(0.8) * fade * 1.15;
        sparks.push(FireSparkInstance {
            pos_size: [x, y, z, 0.028 + hash_f32(s0 ^ 5) * 0.026],
            vel_temp: [vx, vy, vz, temp],
            alpha_stretch: [alpha, 0.55, hash_f32(s0 ^ 6), 0.0],
        });
    }
}

fn keep_smoke_particle(birth_index: u32, max_puffs: usize, initial_target_count: i32) -> bool {
    let k = max_puffs.max(1) as u64;
    let n = (initial_target_count.max(1) as u64).max(k);
    let i = u64::from(birth_index);
    (i * k).div_ceil(n) != ((i + 1) * k).div_ceil(n)
}

pub(super) fn effective_group_fade(group: &LpgrGroup, alpha: f32) -> f32 {
    let mut fade = group.group_fade.clamp(0.0, 1.0);
    if group.state == LpgrGroupState::FadeOut && group.fade_out_ticks > 0 {
        let denom = (group.fade_out_ticks - 1).max(1) as f32;
        let t = ((group.state_ticks as f32 - 1.0 + alpha.clamp(0.0, 1.0)).max(0.0) / denom)
            .clamp(0.0, 1.0);
        let smooth_out = (1.0 - t) * (1.0 - t);
        fade = fade.min(smooth_out);
    }
    fade
}

fn emit_airborne_fire_brand(
    brand: AirborneFireBrand,
    t_sec: f32,
    seed: u32,
    fade: f32,
    volumes: &mut Vec<FireVolumeInstance>,
    sparks: &mut Vec<FireSparkInstance>,
) {
    if fade <= 1e-3 {
        return;
    }
    let p = brand.world_pos;
    let vel = if brand.speed > 0.15 {
        brand.world_vel
    } else {
        [0.0, 2.2, 0.0]
    };
    let speed = len3(vel).max(0.15);
    let head_size = 0.052 + hash_f32(seed ^ 0x101) * 0.012;
    let head_temp = 0.94 + hash_f32(seed ^ 0x202) * 0.06;
    sparks.push(FireSparkInstance {
        pos_size: [p[0], p[1], p[2], head_size],
        vel_temp: [vel[0], vel[1], vel[2], head_temp],
        alpha_stretch: [1.35 * fade, 0.72, hash_f32(seed ^ 0x303), 0.0],
    });

    let tail_dir = normalize3(
        [-vel[0] / speed, -vel[1] / speed + 0.10, -vel[2] / speed],
        [0.0, 1.0, 0.0],
    );
    let up_ref = if tail_dir[1].abs() > 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let perp_a = normalize3(
        [
            tail_dir[1] * up_ref[2] - tail_dir[2] * up_ref[1],
            tail_dir[2] * up_ref[0] - tail_dir[0] * up_ref[2],
            tail_dir[0] * up_ref[1] - tail_dir[1] * up_ref[0],
        ],
        [1.0, 0.0, 0.0],
    );
    let perp_b = [
        tail_dir[1] * perp_a[2] - tail_dir[2] * perp_a[1],
        tail_dir[2] * perp_a[0] - tail_dir[0] * perp_a[2],
        tail_dir[0] * perp_a[1] - tail_dir[1] * perp_a[0],
    ];

    for i in 0..3u32 {
        let s0 = seed.wrapping_add((i + 1).wrapping_mul(6_151));
        let frac = (i as f32 + 1.0) / 3.0;
        let dist_back = (0.09 + frac * 0.24) * (0.85 + hash_f32(s0 ^ 1) * 0.30);
        let swirl = t_sec * 11.0 + hash_f32(s0 ^ 2) * TAU + (i as f32) * 2.1;
        let jitter_r = 0.018 + frac * 0.036;
        let fx = p[0]
            + tail_dir[0] * dist_back
            + (perp_a[0] * swirl.cos() + perp_b[0] * swirl.sin()) * jitter_r;
        let fy = p[1]
            + tail_dir[1] * dist_back
            + (perp_a[1] * swirl.cos() + perp_b[1] * swirl.sin()) * jitter_r;
        let fz = p[2]
            + tail_dir[2] * dist_back
            + (perp_a[2] * swirl.cos() + perp_b[2] * swirl.sin()) * jitter_r;
        let f_size = (0.030 - frac * 0.011).max(0.015);
        let f_temp = (0.84 - frac * 0.40).clamp(0.28, 0.92);
        let f_alpha = (1.0 - frac * 0.52) * fade * 0.95;
        sparks.push(FireSparkInstance {
            pos_size: [fx, fy, fz, f_size],
            vel_temp: [vel[0] * 0.65, vel[1] * 0.65 + 0.30, vel[2] * 0.65, f_temp],
            alpha_stretch: [f_alpha, 0.52, hash_f32(s0 ^ 3), 0.0],
        });
    }

    let tail_len = (brand.speed * 0.042).clamp(0.16, 0.34);
    let pos_a = add3(p, scale3(tail_dir, 0.02));
    let pos_b = add3(pos_a, scale3(tail_dir, tail_len));
    push_flame_ribbon_segment(
        pos_a,
        pos_b,
        0.0,
        1.0,
        0.038,
        2.25,
        1.06,
        fade * 0.92,
        volumes,
    );
}

fn emit_landing_scatter_sparks(
    origin: [f32; 3],
    landed_elapsed_ticks: f32,
    seed: u32,
    fade: f32,
    sparks: &mut Vec<FireSparkInstance>,
) {
    const LANDING_SCATTER_TICKS: f32 = 6.0;
    if fade <= 1e-3 || landed_elapsed_ticks < 0.0 || landed_elapsed_ticks >= LANDING_SCATTER_TICKS {
        return;
    }
    let age_norm = (landed_elapsed_ticks / LANDING_SCATTER_TICKS).clamp(0.0, 1.0);
    let t = (age_norm + 0.08) * 0.24;
    let gravity = 6.5;
    for i in 0..4u32 {
        let s0 = seed.wrapping_add((i + 1).wrapping_mul(8_191));
        let az = hash_f32(s0 ^ 1) * TAU + (i as f32) * (TAU / 4.0);
        let elev = 0.36 + hash_f32(s0 ^ 2) * 0.54;
        let spd = 1.6 + hash_f32(s0 ^ 3) * 1.2;
        let dx = az.cos() * elev.cos();
        let dy = elev.sin();
        let dz = az.sin() * elev.cos();
        let x = origin[0] + dx * (0.04 + spd * t);
        let y = (origin[1] + 0.05 + dy * spd * t - 0.5 * gravity * t * t).max(origin[1] + 0.02);
        let z = origin[2] + dz * (0.04 + spd * t);
        let vx = dx * spd;
        let vy = dy * spd - gravity * t;
        let vz = dz * spd;
        let temp = (0.86 - age_norm * 0.48).clamp(0.28, 0.88);
        let alpha = (1.0 - age_norm).powf(1.1) * fade * 1.20;
        let size = 0.024 + hash_f32(s0 ^ 4) * 0.010;
        sparks.push(FireSparkInstance {
            pos_size: [x, y, z, size],
            vel_temp: [vx, vy, vz, temp],
            alpha_stretch: [alpha, 0.48, hash_f32(s0 ^ 5), 0.0],
        });
    }
}

struct LpgrEmitCtx<'a> {
    sprite_tag: FourCC,
    group: &'a LpgrGroup,
    spri: Option<&'a SpriDef>,
    mesh: &'a mandrake_tag::mesh::MeshTag,
    alpha: f32,
    t_sec: f32,
    seed_u32: u32,
    seed_f: f32,
    fade: f32,
    origin_world: [f32; 3],
    scale_factor: f32,
    init_rad: f32,
    ground_motion: GroundFireMotionState,
    fireball_motion: Option<FireballMotion>,
}

fn emit_torch_flame(
    ctx: &LpgrEmitCtx<'_>,
    volumes: &mut Vec<FireVolumeInstance>,
    sparks: &mut Vec<FireSparkInstance>,
) {
    let mut avg_pos = [0.0f32; 3];
    let n = ctx.group.particles.len() as f32;
    for p in &ctx.group.particles {
        let wp = interp_particle_world(ctx.mesh, p, ctx.alpha);
        avg_pos[0] += wp[0];
        avg_pos[1] += wp[1];
        avg_pos[2] += wp[2];
    }
    avg_pos[0] /= n;
    avg_pos[1] /= n;
    avg_pos[2] /= n;

    let r = (0.08 + ctx.scale_factor * 0.14).clamp(0.13, 0.38);
    let h = (r * 2.86).clamp(0.40, 1.18);
    let lean_x = ((avg_pos[0] - ctx.origin_world[0]) * 1.9).clamp(-0.65, 0.65);
    let lean_z = ((avg_pos[2] - ctx.origin_world[2]) * 1.9).clamp(-0.65, 0.65);
    let base = [
        ctx.origin_world[0],
        ctx.origin_world[1] + 0.01,
        ctx.origin_world[2],
    ];
    volumes.push(FireVolumeInstance {
        center_kind: [base[0], base[1], base[2], VOLUME_KIND_FLAME],
        extents_age: [r, h, r, 0.0],
        lean_seed: [lean_x, 0.0, lean_z, ctx.seed_f],
        params: [2.05, 0.22, 1.04, ctx.fade],
    });
    emit_rising_embers(
        base,
        r * 0.48,
        h * 0.90,
        5,
        ctx.t_sec,
        ctx.seed_u32,
        ctx.fade,
        sparks,
    );
}

fn emit_campfire_flame(
    ctx: &LpgrEmitCtx<'_>,
    volumes: &mut Vec<FireVolumeInstance>,
    sparks: &mut Vec<FireSparkInstance>,
) {
    let r = (0.42 * ctx.scale_factor.sqrt()).clamp(0.36, 0.88);
    let h = r * 2.45;
    let base = [
        ctx.origin_world[0],
        ctx.origin_world[1] + 0.04,
        ctx.origin_world[2],
    ];
    volumes.push(FireVolumeInstance {
        center_kind: [base[0], base[1], base[2], VOLUME_KIND_FLAME],
        extents_age: [r, h, r, 0.0],
        lean_seed: [0.0, 0.0, 0.0, ctx.seed_f],
        params: [2.50, 0.42, 1.08, ctx.fade],
    });
    for sub in 0..2u32 {
        let ang = ctx.seed_f * TAU + (sub as f32) * PI + 0.7;
        let off = r * 0.28;
        volumes.push(FireVolumeInstance {
            center_kind: [
                base[0] + ang.cos() * off,
                base[1],
                base[2] + ang.sin() * off,
                VOLUME_KIND_FLAME,
            ],
            extents_age: [r * 0.72, h * 0.80, r * 0.72, 0.0],
            lean_seed: [
                ang.cos() * 0.12,
                0.0,
                ang.sin() * 0.12,
                hash_f32(ctx.seed_u32 ^ (sub + 11)),
            ],
            params: [2.02, 0.28, 1.02, ctx.fade],
        });
    }
    emit_rising_embers(
        base,
        r * 0.65,
        h * 1.15,
        8,
        ctx.t_sec,
        ctx.seed_u32,
        ctx.fade,
        sparks,
    );
}

fn emit_ground_flame(
    ctx: &LpgrEmitCtx<'_>,
    ground_cards: &mut Vec<GroundFireCardInstance>,
    volumes: &mut Vec<FireVolumeInstance>,
    sparks: &mut Vec<FireSparkInstance>,
) {
    if let GroundFireMotionState::Airborne(brand) = ctx.ground_motion {
        emit_airborne_fire_brand(brand, ctx.t_sec, ctx.seed_u32, ctx.fade, volumes, sparks);
        return;
    }
    let (grow_elapsed_ticks, just_landed) = match ctx.ground_motion {
        GroundFireMotionState::Static => (None, false),
        GroundFireMotionState::Landed {
            elapsed_ticks,
            just_landed,
        } => (Some(elapsed_ticks), just_landed),
        GroundFireMotionState::Airborne(_) => unreachable!(),
    };
    if just_landed && let Some(elapsed) = grow_elapsed_ticks {
        emit_landing_scatter_sparks(ctx.origin_world, elapsed, ctx.seed_u32, ctx.fade, sparks);
    }
    let grow_ticks = if ctx.group.def.fade_in_base > 0 {
        f32::from(ctx.group.def.fade_in_base).clamp(22.0, 28.0)
    } else {
        24.0
    };
    let (die_s, die_fade) = if ctx.group.state == LpgrGroupState::FadeOut {
        (
            smoothstep_f32(0.0, 1.0, ctx.fade.sqrt()),
            ctx.fade.powf(0.75),
        )
    } else {
        (1.0, ctx.fade)
    };
    let sub_grow = |delay_frac: f32| -> (f32, f32) {
        let Some(elapsed) = grow_elapsed_ticks else {
            return (1.0, 1.0);
        };
        let delay = grow_ticks * delay_frac;
        let dur = (grow_ticks * (1.0 - delay_frac)).max(12.0);
        let local_t = ((elapsed - delay) / dur).clamp(0.0, 1.0);
        let g = smoothstep_f32(0.0, 1.0, local_t);
        (g, g.powf(0.65))
    };
    if ctx.init_rad > 0.65 {
        let step = (ctx.group.particles.len() / 8).max(1);
        for (pi, p) in ctx.group.particles.iter().step_by(step).take(8).enumerate() {
            let delay_frac = [0.0, 0.16, 0.30, 0.44][pi % 4];
            let (grow_s, grow_fade) = sub_grow(delay_frac);
            let life_s = grow_s * die_s;
            let fade_eff = die_fade * grow_fade;
            if fade_eff <= 1e-3 {
                continue;
            }
            let cur = p.world_fixed();
            let wp = m3_fixed_f32_to_world(ctx.mesh, cur[0] as f32, cur[1] as f32, cur[2] as f32);
            let p_seed = ctx.seed_u32.wrapping_add(pi as u32 * 97);
            let w_base = (0.70 * ctx.scale_factor.sqrt() * (0.85 + hash_f32(p_seed ^ 1) * 0.32))
                .clamp(0.50, 1.35);
            let h_base = w_base * (0.90 + hash_f32(p_seed ^ 2) * 0.36);
            let w = w_base * (0.16 + 0.84 * life_s);
            let h = h_base * (0.08 + 0.92 * life_s);
            let lean_x = (hash_f32(p_seed ^ 3) - 0.5) * 0.28;
            let lean_z = (hash_f32(p_seed ^ 4) - 0.5) * 0.28;
            let flip = if (p_seed & 1) == 0 { 1.0 } else { -1.0 };
            let layer_base = hash_f32(p_seed ^ 5) * 5.0;
            let intensity = 0.68 + hash_f32(p_seed ^ 6) * 0.24;
            ground_cards.push(GroundFireCardInstance {
                base_width: [wp[0], wp[1] - 0.08 * life_s, wp[2], w],
                height_lean_seed: [h, lean_x, lean_z, hash_f32(p_seed)],
                layer_flip_int_fade: [layer_base, flip, intensity, fade_eff],
            });
        }
    } else {
        let w_base = ((0.68 + ctx.init_rad * 0.52) * ctx.scale_factor.sqrt()).clamp(0.52, 1.38);
        let h_base = w_base * 0.98;
        let (grow0, fade0) = sub_grow(0.0);
        let life0 = grow0 * die_s;
        let fade_eff0 = die_fade * fade0;
        if fade_eff0 > 1e-3 {
            let w0 = w_base * (0.16 + 0.84 * life0);
            let h0 = h_base * (0.08 + 0.92 * life0);
            let base0 = [
                ctx.origin_world[0],
                ctx.origin_world[1] - 0.08 * life0,
                ctx.origin_world[2],
            ];
            let flip0 = if (ctx.seed_u32 & 1) == 0 { 1.0 } else { -1.0 };
            ground_cards.push(GroundFireCardInstance {
                base_width: [base0[0], base0[1], base0[2], w0],
                height_lean_seed: [h0, 0.0, 0.0, ctx.seed_f],
                layer_flip_int_fade: [hash_f32(ctx.seed_u32 ^ 7) * 5.0, flip0, 0.88, fade_eff0],
            });
            if life0 > 0.15 {
                let ember_fade = smoothstep_f32(0.15, 0.75, life0) * die_fade * 0.70;
                emit_rising_embers(
                    base0,
                    w0 * 0.44,
                    h0 * 1.15,
                    4,
                    ctx.t_sec,
                    ctx.seed_u32,
                    ember_fade,
                    sparks,
                );
            }
        }
        for (sub, &delay_frac) in [0.16f32, 0.30, 0.44].iter().enumerate() {
            let (grow_s, grow_fade) = sub_grow(delay_frac);
            let life_s = grow_s * die_s;
            let fade_eff = die_fade * grow_fade;
            if fade_eff <= 1e-3 {
                continue;
            }
            let s0 = ctx.seed_u32.wrapping_add((sub as u32 + 1) * 313);
            let ang = ctx.seed_f * TAU + (sub as f32) * (TAU / 3.0) + 0.45;
            let off = w_base * (0.28 + hash_f32(s0 ^ 1) * 0.22);
            let w_sub = w_base * (0.68 + hash_f32(s0 ^ 2) * 0.24) * (0.16 + 0.84 * life_s);
            let h_sub = h_base * (0.66 + hash_f32(s0 ^ 3) * 0.26) * (0.08 + 0.92 * life_s);
            let lean_x = ang.cos() * 0.16;
            let lean_z = ang.sin() * 0.16;
            let flip = if (s0 & 1) == 0 { 1.0 } else { -1.0 };
            ground_cards.push(GroundFireCardInstance {
                base_width: [
                    ctx.origin_world[0] + ang.cos() * off,
                    ctx.origin_world[1] - 0.08 * life_s,
                    ctx.origin_world[2] + ang.sin() * off,
                    w_sub,
                ],
                height_lean_seed: [h_sub, lean_x, lean_z, hash_f32(s0 ^ 4)],
                layer_flip_int_fade: [
                    hash_f32(s0 ^ 5) * 5.0,
                    flip,
                    0.62 + hash_f32(s0 ^ 6) * 0.22,
                    fade_eff,
                ],
            });
        }
    }
}

fn emit_fireball_core(
    ctx: &LpgrEmitCtx<'_>,
    volumes: &mut Vec<FireVolumeInstance>,
    sparks: &mut Vec<FireSparkInstance>,
) {
    // Extinguish lingering flight-core blur rapidly on impact so the detonation flash snaps cleanly.
    let fade = if ctx.sprite_tag.0 == *b"waf2" && ctx.group.state == LpgrGroupState::FadeOut {
        let out_ticks = (ctx.group.state_ticks as f32 + ctx.alpha.clamp(0.0, 1.0)).max(0.0);
        let quick = (1.0 - out_ticks / 3.0).clamp(0.0, 1.0);
        ctx.fade * quick * quick
    } else {
        ctx.fade
    };
    if fade <= 1e-4 {
        return;
    }
    let r = (0.70 * ctx.scale_factor.sqrt()).clamp(0.46, 1.02);
    let (head_pos, tail_dir, in_flight, flight_speed) = match ctx.fireball_motion {
        Some(fm) => (
            fm.head_pos,
            normalize3(
                [-fm.travel_dir[0], -fm.travel_dir[1], -fm.travel_dir[2]],
                [0.0, 1.0, 0.0],
            ),
            true,
            fm.speed,
        ),
        None => (ctx.origin_world, [0.0, 1.0, 0.0], false, 0.0),
    };
    volumes.push(FireVolumeInstance {
        center_kind: [head_pos[0], head_pos[1], head_pos[2], VOLUME_KIND_FIREBALL],
        extents_age: [r, r, r, 0.0],
        lean_seed: [tail_dir[0], tail_dir[1], tail_dir[2], ctx.seed_f],
        params: [2.65, 0.0, 1.14, fade],
    });
    if in_flight {
        let wake_len = (r * 1.85 + (flight_speed * 0.02).clamp(0.0, 0.25)).clamp(1.05, 1.38);
        let wake_r = (r * 0.48).clamp(0.22, 0.42);
        let wake_start = add3(head_pos, scale3(tail_dir, r * 0.22));
        let knots = [(0.0f32, 0.32f32), (0.32, 0.66), (0.66, 1.0)];
        for &(u0, u1) in &knots {
            let pos_a = add3(wake_start, scale3(tail_dir, u0 * wake_len));
            let pos_b = add3(wake_start, scale3(tail_dir, u1 * wake_len));
            push_flame_ribbon_segment(pos_a, pos_b, u0, u1, wake_r, 2.55, 1.12, fade, volumes);
        }
    }
    let initial_target = ctx
        .group
        .initial_target_count
        .max(i32::from(ctx.group.def.target_count_base));
    for p in &ctx.group.particles {
        if !keep_smoke_particle(p.birth_index, 14, initial_target) {
            continue;
        }
        let wp = interp_particle_world(ctx.mesh, p, ctx.alpha);
        let ps = p.seed;
        let p_age = ctx.group.particle_life_progress(p, ctx.spri, ctx.alpha);
        let drift = p_age * r * 0.45;
        let jx = (hash_f32(ps ^ 0x1357_9bdf) - 0.5) * r * 0.55 + tail_dir[0] * drift;
        let jy = (hash_f32(ps ^ 0x2468_ace0) - 0.5) * r * 0.55 + tail_dir[1] * drift;
        let jz = (hash_f32(ps ^ 0x3579_bdf1) - 0.5) * r * 0.55 + tail_dir[2] * drift;
        let spark_size = 0.022 + hash_f32(ps ^ 0x468a_ce13) * 0.016;
        sparks.push(FireSparkInstance {
            pos_size: [wp[0] + jx, wp[1] + jy, wp[2] + jz, spark_size],
            vel_temp: [
                tail_dir[0] * 2.0,
                tail_dir[1] * 2.0 + 0.35,
                tail_dir[2] * 2.0,
                (1.0 - p_age * 0.65).clamp(0.20, 1.0),
            ],
            alpha_stretch: [
                (1.0 - p_age).powf(1.2) * fade * 0.95,
                0.60,
                hash_f32(ps ^ 0x579b_df24),
                0.0,
            ],
        });
    }
}

fn emit_explosion_core(
    ctx: &LpgrEmitCtx<'_>,
    volumes: &mut Vec<FireVolumeInstance>,
    sparks: &mut Vec<FireSparkInstance>,
) {
    let group_age = ctx.group.group_life_progress(ctx.spri, ctx.alpha);
    if ctx.sprite_tag.0 == *b"waex" {
        emit_warlock_magic_blast(
            ctx.group,
            ctx.origin_world,
            ctx.scale_factor,
            group_age,
            ctx.alpha,
            ctx.seed_u32,
            ctx.seed_f,
            ctx.fade,
            volumes,
            sparks,
        );
        return;
    }
    let is_brief_flash = ctx.sprite_tag.0 == *b"exhd";
    if is_brief_flash && let Some(fm) = ctx.fireball_motion {
        let flash_tail = 1.0 - smoothstep_f32(0.25, 0.95, group_age);
        let flare_fade = ctx.fade * flash_tail * flash_tail;
        if flare_fade > 1e-4 {
            let flare_r = (0.58 + ctx.scale_factor * 0.14).clamp(0.56, 0.88);
            let tail_dir = normalize3(
                [-fm.travel_dir[0], -fm.travel_dir[1], -fm.travel_dir[2]],
                [0.0, 1.0, 0.0],
            );
            volumes.push(FireVolumeInstance {
                center_kind: [
                    fm.head_pos[0],
                    fm.head_pos[1],
                    fm.head_pos[2],
                    VOLUME_KIND_MAGIC_BLAST,
                ],
                extents_age: [
                    flare_r,
                    flare_r,
                    flare_r,
                    (group_age * 0.65).clamp(0.0, 0.85),
                ],
                lean_seed: [tail_dir[0], tail_dir[1], tail_dir[2], ctx.seed_f],
                params: [1.55, 0.90, 1.12, flare_fade * 0.85],
            });
        }
        return;
    }
    let blast_r = if ctx.scale_factor >= 3.0 {
        (0.92 + ctx.scale_factor * 0.08).clamp(1.15, 1.55)
    } else if is_brief_flash {
        (0.72 + ctx.scale_factor * 0.28).clamp(0.78, 1.25)
    } else {
        (0.62 + ctx.scale_factor * 0.25).clamp(0.70, 1.25)
    };
    // Brief fireball-heart sprites (exhd) stay incandescent while companion smoke groups handle soot.
    let core_age = if is_brief_flash {
        (group_age * 0.40).clamp(0.0, 0.44)
    } else {
        (group_age * 1.04).clamp(0.0, 1.0)
    };
    let core_smoke = if is_brief_flash { 0.31 } else { 0.72 };
    let core_fade = if is_brief_flash {
        let flash_tail = 1.0 - smoothstep_f32(0.42, 0.96, group_age);
        ctx.fade * flash_tail * flash_tail
    } else {
        ctx.fade
    };
    let core_intensity = if is_brief_flash { 2.25 } else { 1.95 };
    let rise = blast_r * (0.06 + core_age * 0.34);
    let hero_center = [
        ctx.origin_world[0],
        ctx.origin_world[1] + rise,
        ctx.origin_world[2],
    ];
    let hero_ax = 0.94 + hash_f32(ctx.seed_u32 ^ 0x1111) * 0.14;
    let hero_az = 0.94 + hash_f32(ctx.seed_u32 ^ 0x2222) * 0.14;
    if core_fade > 1e-4 && (is_brief_flash || core_age < 0.98) {
        volumes.push(FireVolumeInstance {
            center_kind: [
                hero_center[0],
                hero_center[1],
                hero_center[2],
                VOLUME_KIND_EXPLOSION,
            ],
            extents_age: [
                blast_r * hero_ax,
                blast_r * (0.92 + core_age * 0.28),
                blast_r * hero_az,
                core_age,
            ],
            lean_seed: [0.0, 0.0, 0.0, ctx.seed_f],
            params: [core_intensity, core_smoke, 1.08, core_fade],
        });
        let spread_growth = group_age.powf(0.48);
        for (lobe, prof) in EXPLOSION_LOBE_PROFILES.iter().enumerate() {
            let s0 = ctx.seed_u32.wrapping_add((lobe as u32 + 1) * 1993);
            let az = hash_f32(s0 ^ 1) * TAU + (lobe as f32) * 1.2566;
            let elev = if lobe == 1 {
                0.42 + hash_f32(s0 ^ 2) * 0.45
            } else {
                (hash_f32(s0 ^ 2) - 0.18) * 0.78
            };
            let lr = blast_r * prof.r_mult * (0.88 + hash_f32(s0 ^ 3) * 0.26);
            let dist =
                blast_r * prof.spread_mult * spread_growth * (0.85 + hash_f32(s0 ^ 6) * 0.30);
            let l_age =
                (core_age * prof.age_mult * (1.0 + hash_f32(s0 ^ 4) * 0.08)).clamp(0.0, 1.0);
            if !is_brief_flash && l_age >= 0.98 {
                continue;
            }
            let az_aspect = 0.90 + hash_f32(s0 ^ 7) * 0.22;
            volumes.push(FireVolumeInstance {
                center_kind: [
                    hero_center[0] + az.cos() * elev.cos() * dist,
                    hero_center[1] + elev.sin() * dist * 0.78,
                    hero_center[2] + az.sin() * elev.cos() * dist,
                    VOLUME_KIND_EXPLOSION,
                ],
                extents_age: [lr * prof.ax, lr * prof.ay, lr * az_aspect, l_age],
                lean_seed: [0.0, 0.0, 0.0, hash_f32(s0 ^ 5)],
                params: [
                    core_intensity * 0.80 * (0.85 + prof.r_mult * 0.35),
                    core_smoke * 0.92,
                    1.02,
                    core_fade * (0.78 + prof.r_mult * 0.28).min(0.95),
                ],
            });
        }
    }
    let is_dwarf_blast = ctx.sprite_tag.0 == *b"exhd"
        || ctx.sprite_tag.0 == *b"spar"
        || ctx.sprite_tag.0 == *b"spas";
    let spark_radius_scale = if is_dwarf_blast { 0.5 } else { 1.0 };
    let spark_count = if blast_r > 1.2 { 52 } else { 32 };
    emit_explosion_sparks(
        ctx.origin_world,
        blast_r * 1.35,
        spark_radius_scale,
        group_age,
        spark_count,
        ctx.seed_u32,
        ctx.fade,
        sparks,
    );
}

fn emit_explosion_smoke(ctx: &LpgrEmitCtx<'_>, volumes: &mut Vec<FireVolumeInstance>) {
    if ctx.sprite_tag.0 == *b"grfs"
        && matches!(ctx.ground_motion, GroundFireMotionState::Airborne(_))
    {
        return;
    }
    let grow_elapsed_ticks = match ctx.ground_motion {
        GroundFireMotionState::Static => None,
        GroundFireMotionState::Landed { elapsed_ticks, .. } => Some(elapsed_ticks),
        GroundFireMotionState::Airborne(_) => None,
    };
    let is_warlock_contrail = ctx.sprite_tag.0 == *b"wacs";
    let is_ground_smoke = ctx.sprite_tag.0 == *b"grfs";
    let smoke_grow_fade = if is_ground_smoke {
        if let Some(elapsed) = grow_elapsed_ticks {
            let grow_ticks = if ctx.group.def.fade_in_base > 0 {
                f32::from(ctx.group.def.fade_in_base).clamp(22.0, 28.0)
            } else {
                24.0
            };
            smoothstep_f32(grow_ticks * 0.15, grow_ticks, elapsed)
        } else {
            1.0
        }
    } else {
        1.0
    };
    let smoke_fade = ctx.fade * smoke_grow_fade;
    if smoke_fade <= 1e-4 {
        return;
    }
    let max_puffs = if is_warlock_contrail {
        22usize
    } else if is_ground_smoke {
        4usize
    } else {
        5usize
    };
    let base_r = if is_warlock_contrail {
        (0.42 + ctx.scale_factor * 0.14).clamp(0.42, 0.72)
    } else if is_ground_smoke {
        (0.24 + ctx.scale_factor * 0.08).clamp(0.24, 0.46)
    } else {
        (0.30 + ctx.scale_factor * 0.13).clamp(0.34, 0.82)
    };
    let opacity = if is_warlock_contrail {
        0.88
    } else if is_ground_smoke {
        0.42
    } else {
        0.44
    };
    let scale_base_f = f32::from(ctx.group.def.scale_base.max(32));
    let initial_target = ctx
        .group
        .initial_target_count
        .max(i32::from(ctx.group.def.target_count_base));
    let shear_origin = if is_warlock_contrail {
        ctx.fireball_motion
            .map_or(ctx.origin_world, |fm| fm.head_pos)
    } else {
        ctx.origin_world
    };

    for p in &ctx.group.particles {
        if !keep_smoke_particle(p.birth_index, max_puffs, initial_target) {
            continue;
        }
        let wp = interp_particle_world(ctx.mesh, p, ctx.alpha);
        let p_age = ctx.group.particle_life_progress(p, ctx.spri, ctx.alpha);
        if is_warlock_contrail && p_age < 0.03 {
            continue;
        }
        if is_ground_smoke && p_age < 0.12 {
            continue;
        }
        let contrail_in = if is_warlock_contrail {
            smoothstep_f32(0.03, 0.12, p_age)
        } else {
            1.0
        };

        let ps = p.seed;
        let p_scale = if p.scale_q8 > 0 {
            (f32::from(p.scale_q8) / scale_base_f).clamp(0.60, 1.55)
        } else {
            1.0
        };
        let u_size = hash_f32(ps ^ 0x1357_9bdf);
        let size_mult = if is_warlock_contrail {
            (0.76 + u_size * 0.56) * p_scale
        } else if is_ground_smoke {
            (0.68 + u_size * 0.64) * p_scale
        } else {
            let skewed = if u_size < 0.34 {
                0.44 + (u_size / 0.34) * 0.28
            } else if u_size < 0.76 {
                0.76 + ((u_size - 0.34) / 0.42) * 0.42
            } else {
                1.24 + ((u_size - 0.76) / 0.24) * 0.44
            };
            skewed * p_scale
        };
        let size_norm = ((size_mult - 0.44) / 1.24).clamp(0.0, 1.0);
        // Keep fade_rate >= 1.08 for every puff so all puffs hit zero opacity before dying.
        let fade_rate = if is_warlock_contrail {
            1.12
        } else if is_ground_smoke {
            1.08
        } else {
            1.44 - size_norm * 0.34
        };
        let eff_age = (p_age * fade_rate).clamp(0.0, 1.0);
        if eff_age >= 0.98 {
            continue;
        }

        let puff_r = if is_warlock_contrail {
            base_r * size_mult * (0.68 + p_age * 0.88)
        } else {
            base_r * size_mult * (0.68 + p_age * 0.56)
        };
        let aspect_y = 0.72 + hash_f32(ps ^ 0x2468_ace0) * 0.54;
        let aspect_xz = 0.82 + hash_f32(ps ^ 0x3579_bdf1) * 0.38;
        let rx = puff_r * aspect_xz;
        let rz = puff_r / aspect_xz.sqrt();
        let ry = puff_r * aspect_y;

        let dx = wp[0] - shear_origin[0];
        let dz = wp[2] - shear_origin[2];
        let horiz = (dx * dx + dz * dz).sqrt();
        let swirl_ang = hash_f32(ps ^ 0x468a_ce13) * TAU;
        let shear_mag = 0.28 + hash_f32(ps ^ 0x579b_df24) * 0.52;
        let (shear_x, shear_z) = if horiz > 0.04 {
            (
                (dx / horiz) * shear_mag + swirl_ang.cos() * 0.22,
                (dz / horiz) * shear_mag + swirl_ang.sin() * 0.22,
            )
        } else {
            (swirl_ang.cos() * shear_mag, swirl_ang.sin() * shear_mag)
        };

        let jitter_ang = hash_f32(ps ^ 0x68ac_e035) * TAU;
        let jitter_r = base_r * 0.14 * hash_f32(ps ^ 0x79bd_f146);
        let cx = wp[0] + jitter_ang.cos() * jitter_r;
        let cy = wp[1] + ry * 0.14;
        let cz = wp[2] + jitter_ang.sin() * jitter_r;

        let puff_opacity =
            opacity * (0.64 + size_norm * 0.50) * (0.86 + hash_f32(ps ^ 0x8ace_0257) * 0.28);
        let soot_shade = if is_warlock_contrail {
            (1.98 - size_norm * 0.34 + (hash_f32(ps ^ 0x9bdf_1368) - 0.5) * 0.28).clamp(1.52, 2.38)
        } else {
            (1.22 - size_norm * 0.28 + (hash_f32(ps ^ 0x9bdf_1368) - 0.5) * 0.22).clamp(0.80, 1.44)
        };
        let under_heat = if is_warlock_contrail {
            let head_ember = (1.0 - smoothstep_f32(0.04, 0.30, p_age)) * 1.15;
            if head_ember > 1e-3 {
                1.0 + head_ember
            } else {
                ((1.0 - p_age * 1.8).max(0.0) * 0.65).clamp(0.0, 1.0)
            }
        } else {
            ((1.0 - p_age * 1.65).max(0.0) * 0.92).clamp(0.0, 1.0)
        };

        volumes.push(FireVolumeInstance {
            center_kind: [cx, cy, cz, VOLUME_KIND_SMOKE],
            extents_age: [rx, ry, rz, eff_age],
            lean_seed: [shear_x, 0.0, shear_z, hash_f32(ps ^ 0xace0_2479)],
            params: [
                soot_shade,
                puff_opacity,
                under_heat,
                smoke_fade * contrail_in,
            ],
        });
    }
}

fn emit_fire_embers(ctx: &LpgrEmitCtx<'_>, sparks: &mut Vec<FireSparkInstance>) {
    let is_dwarf_sparks = ctx.sprite_tag.0 == *b"exsd";
    for (si, p) in ctx.group.particles.iter().enumerate() {
        let mut wp = interp_particle_world(ctx.mesh, p, ctx.alpha);
        let prev = p.prev_world_fixed;
        let prev_w =
            m3_fixed_f32_to_world(ctx.mesh, prev[0] as f32, prev[1] as f32, prev[2] as f32);
        let mut vx = (wp[0] - prev_w[0]) * 30.0;
        let mut vy = (wp[1] - prev_w[1]) * 30.0;
        let mut vz = (wp[2] - prev_w[2]) * 30.0;
        if is_dwarf_sparks {
            wp[0] = ctx.origin_world[0] + (wp[0] - ctx.origin_world[0]) * 0.5;
            wp[1] = ctx.origin_world[1] + (wp[1] - ctx.origin_world[1]) * 0.5;
            wp[2] = ctx.origin_world[2] + (wp[2] - ctx.origin_world[2]) * 0.5;
            vx *= 0.5;
            vy *= 0.5;
            vz *= 0.5;
        }
        let p_age = ctx.group.particle_life_progress(p, ctx.spri, ctx.alpha);
        let s0 = ctx.seed_u32.wrapping_add(si as u32 * 919);
        let swirl_ang = hash_f32(s0 ^ 1) * TAU + p_age * 4.5 + ctx.t_sec * 1.8;
        let swirl_r = (0.04 + p_age * 0.22) * (0.4 + 0.6 * hash_f32(s0 ^ 2));
        if !is_dwarf_sparks && vx * vx + vz * vz < 0.04 {
            wp[0] += swirl_ang.cos() * swirl_r;
            wp[2] += swirl_ang.sin() * swirl_r;
        }
        let temp = (1.0 - p_age * 0.8).clamp(0.12, 1.0);
        let a = (1.0 - p_age).powf(1.2) * ctx.fade;
        sparks.push(FireSparkInstance {
            pos_size: [
                wp[0],
                wp[1],
                wp[2],
                0.024 * ctx.scale_factor.clamp(0.5, 1.8),
            ],
            vel_temp: [vx, vy, vz, temp],
            alpha_stretch: [a, 0.5, hash_f32(s0 ^ 3), 0.0],
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::m3) fn collect_lpgr_enhanced_fire(
    sprite_tag: FourCC,
    group: &LpgrGroup,
    spri: Option<&SpriDef>,
    mesh: &mandrake_tag::mesh::MeshTag,
    alpha: f32,
    t_sec: f32,
    seed_u32: u32,
    ground_motion: GroundFireMotionState,
    fireball_motion: Option<FireballMotion>,
    ground_cards: &mut Vec<GroundFireCardInstance>,
    volumes: &mut Vec<FireVolumeInstance>,
    sparks: &mut Vec<FireSparkInstance>,
) -> bool {
    let Some(kind) = classify_fire_sprite(sprite_tag.0) else {
        return false;
    };
    if group.state == LpgrGroupState::Dead || group.extinguished || group.particles.is_empty() {
        return true;
    }

    let fade = effective_group_fade(group, alpha);
    if fade <= 1e-4 {
        return true;
    }

    let origin_world = m3_fixed_f32_to_world(
        mesh,
        group.origin_fixed[0] as f32,
        group.origin_fixed[1] as f32,
        group.origin_fixed[2] as f32,
    );
    let scale_factor = (f32::from(group.def.scale_base.max(32)) / 256.0).clamp(0.2, 8.0);
    let init_rad = group.def.initial_radius_base.max(0) as f32 / 512.0;
    let seed_f = hash_f32(seed_u32);

    let ctx = LpgrEmitCtx {
        sprite_tag,
        group,
        spri,
        mesh,
        alpha,
        t_sec,
        seed_u32,
        seed_f,
        fade,
        origin_world,
        scale_factor,
        init_rad,
        ground_motion,
        fireball_motion,
    };

    match kind {
        EnhancedFireKind::TorchFlame => emit_torch_flame(&ctx, volumes, sparks),
        EnhancedFireKind::CampfireFlame => emit_campfire_flame(&ctx, volumes, sparks),
        EnhancedFireKind::GroundFlame => emit_ground_flame(&ctx, ground_cards, volumes, sparks),
        EnhancedFireKind::FireballCore => emit_fireball_core(&ctx, volumes, sparks),
        EnhancedFireKind::ExplosionCore => emit_explosion_core(&ctx, volumes, sparks),
        EnhancedFireKind::ExplosionSmoke => emit_explosion_smoke(&ctx, volumes),
        EnhancedFireKind::FireEmbers => emit_fire_embers(&ctx, sparks),
    }

    true
}
