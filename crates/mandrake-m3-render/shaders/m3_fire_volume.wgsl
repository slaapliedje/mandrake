struct FireFrameUniforms {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    camera_pos_time: vec4<f32>,
    viewport_near_far: vec4<f32>,
    sun_dir_strength: vec4<f32>,
    sun_color_ambient: vec4<f32>,
    wind_vel_pad: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> frame: FireFrameUniforms;

@group(1) @binding(0)
var t_depth: texture_depth_2d;

struct VertexInput {
    @location(0) local_pos: vec3<f32>,
    @location(1) center_kind: vec4<f32>,
    @location(2) extents_age: vec4<f32>,
    @location(3) lean_seed: vec4<f32>,
    @location(4) params: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) @interpolate(flat) center_kind: vec4<f32>,
    @location(1) @interpolate(flat) extents_age: vec4<f32>,
    @location(2) @interpolate(flat) lean_seed: vec4<f32>,
    @location(3) @interpolate(flat) params: vec4<f32>,
};

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    let center = in.center_kind.xyz;
    let kind = in.center_kind.w;
    let ext = in.extents_age.xyz;

    // Ground-anchored volumes (flames and flame crowns) span [center.y, center.y + ext.y].
    var world_pos: vec3<f32>;
    if (kind < 0.5 || kind > 5.5) {
        let h_norm = in.local_pos.y * 0.5 + 0.5;
        world_pos = vec3<f32>(
            center.x + in.local_pos.x * ext.x,
            center.y + h_norm * ext.y,
            center.z + in.local_pos.z * ext.z,
        );
    } else {
        world_pos = center + in.local_pos * ext;
    }

    out.clip_position = frame.view_proj * vec4<f32>(world_pos, 1.0);
    out.center_kind = in.center_kind;
    out.extents_age = in.extents_age;
    out.lean_seed = in.lean_seed;
    out.params = in.params;
    return out;
}

fn ign(pos: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pos, vec2<f32>(0.06711056, 0.00583715))));
}

fn hash31(p_in: vec3<f32>) -> f32 {
    var p = fract(p_in * vec3<f32>(0.1031, 0.1030, 0.0973));
    p += dot(p, p.yxz + 33.33);
    return fract((p.x + p.y) * p.z);
}

fn vnoise3(x: vec3<f32>) -> f32 {
    let i = floor(x);
    let f = fract(x);
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);

    let n000 = hash31(i + vec3<f32>(0.0, 0.0, 0.0));
    let n100 = hash31(i + vec3<f32>(1.0, 0.0, 0.0));
    let n010 = hash31(i + vec3<f32>(0.0, 1.0, 0.0));
    let n110 = hash31(i + vec3<f32>(1.0, 1.0, 0.0));
    let n001 = hash31(i + vec3<f32>(0.0, 0.0, 1.0));
    let n101 = hash31(i + vec3<f32>(1.0, 0.0, 1.0));
    let n011 = hash31(i + vec3<f32>(0.0, 1.0, 1.0));
    let n111 = hash31(i + vec3<f32>(1.0, 1.0, 1.0));

    let nx00 = mix(n000, n100, u.x);
    let nx10 = mix(n010, n110, u.x);
    let nx01 = mix(n001, n101, u.x);
    let nx11 = mix(n011, n111, u.x);

    let nxy0 = mix(nx00, nx10, u.y);
    let nxy1 = mix(nx01, nx11, u.y);
    return mix(nxy0, nxy1, u.z);
}

// Inline rotation avoids a module-scope mat3x3 constant, which older Metal
// compilers emit with a global constructor and reject at pipeline creation.
fn oct_rot(p: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        0.80 * p.x + 0.60 * p.y,
        -0.48 * p.x + 0.64 * p.y + 0.60 * p.z,
        0.36 * p.x - 0.48 * p.y + 0.80 * p.z,
    );
}

fn fbm3(p_in: vec3<f32>) -> f32 {
    var p = p_in;
    var sum = 0.0;
    var amp = 0.54;
    sum += amp * vnoise3(p);
    p = oct_rot(p) * 2.07 + vec3<f32>(17.3, 9.1, 31.7);
    amp *= 0.5;
    sum += amp * vnoise3(p);
    p = oct_rot(p) * 2.03 + vec3<f32>(11.9, 23.4, 7.2);
    amp *= 0.5;
    sum += amp * vnoise3(p);
    return sum / 0.945;
}

fn billow_fbm3(p_in: vec3<f32>) -> f32 {
    var p = p_in;
    var sum = 0.0;
    var amp = 0.56;
    var norm = 0.0;
    for (var o = 0; o < 3; o = o + 1) {
        let n = vnoise3(p);
        let ridge = 1.0 - abs(n * 2.0 - 1.0);
        sum += amp * (ridge * ridge);
        norm += amp;
        p = oct_rot(p) * 2.11 + vec3<f32>(13.7, 29.3, 7.1);
        amp *= 0.48;
    }
    return clamp(sum / norm, 0.0, 1.0);
}

fn blackbody_linear(kelvin_in: f32) -> vec3<f32> {
    let t = clamp(kelvin_in, 750.0, 6200.0) / 100.0;
    var r: f32;
    var g: f32;
    var b: f32;
    if (t <= 66.0) {
        r = 1.0;
        g = clamp(0.39008158 * log(max(t, 1.0)) - 0.63184144, 0.0, 1.0);
        if (t <= 19.0) {
            b = 0.0;
        } else {
            b = clamp(0.54320679 * log(max(t - 10.0, 1.0)) - 1.19625408, 0.0, 1.0);
        }
    } else {
        r = clamp(1.29293618 * pow(t - 60.0, -0.13320476), 0.0, 1.0);
        g = clamp(1.12989086 * pow(t - 60.0, -0.07551485), 0.0, 1.0);
        b = 1.0;
    }
    let lin = pow(vec3<f32>(r, g, b), vec3<f32>(2.3));
    // Shift blackbody toward rich incandescent orange-gold and deep crimson for hydrocarbon/fantasy fire.
    let ember_boost = smoothstep(2800.0, 950.0, kelvin_in);
    let fiery = mix(lin, vec3<f32>(1.0, 0.14, 0.004), ember_boost * 0.68);
    return vec3<f32>(fiery.r, fiery.g * 0.92, fiery.b * 0.62);
}

fn warlock_fire_color(heat_in: f32) -> vec3<f32> {
    let h = clamp(heat_in, 0.0, 1.0);
    let crimson = vec3<f32>(0.44, 0.005, 0.0);
    let red_orange = vec3<f32>(0.90, 0.045, 0.0);
    let tangerine = vec3<f32>(1.0, 0.185, 0.0);
    let canary = vec3<f32>(1.0, 0.85, 0.016);
    let white_gold = vec3<f32>(1.0, 0.98, 0.48);
    if (h < 0.34) {
        return mix(crimson, red_orange, h / 0.34);
    } else if (h < 0.62) {
        return mix(red_orange, tangerine, (h - 0.34) / 0.28);
    } else if (h < 0.86) {
        return mix(tangerine, canary, (h - 0.62) / 0.24);
    }
    return mix(canary, white_gold, (h - 0.86) / 0.14);
}

fn intersect_aabb(ro: vec3<f32>, rd: vec3<f32>, bmin: vec3<f32>, bmax: vec3<f32>) -> vec2<f32> {
    let inv_rd = vec3<f32>(
        select(1e9, 1.0 / rd.x, abs(rd.x) > 1e-6),
        select(1e9, 1.0 / rd.y, abs(rd.y) > 1e-6),
        select(1e9, 1.0 / rd.z, abs(rd.z) > 1e-6),
    );
    let t0 = (bmin - ro) * inv_rd;
    let t1 = (bmax - ro) * inv_rd;
    let tmin = min(t0, t1);
    let tmax = max(t0, t1);
    let t_enter = max(max(tmin.x, tmin.y), tmin.z);
    let t_exit = min(min(tmax.x, tmax.y), tmax.z);
    return vec2<f32>(t_enter, t_exit);
}

fn intersect_unit_sphere(ro: vec3<f32>, rd: vec3<f32>) -> vec2<f32> {
    let a = dot(rd, rd);
    let b = dot(ro, rd);
    let c = dot(ro, ro) - 1.0;
    let disc = b * b - a * c;
    if (disc <= 0.0) {
        return vec2<f32>(1.0, -1.0);
    }
    let s = sqrt(disc);
    return vec2<f32>((-b - s) / a, (-b + s) / a);
}

fn march_flame(
    ro_w: vec3<f32>,
    rd_w: vec3<f32>,
    max_t: f32,
    center: vec3<f32>,
    ext: vec3<f32>,
    lean: vec3<f32>,
    seed: f32,
    params: vec4<f32>,
    jitter: f32,
) -> vec4<f32> {
    let inv_ext = 1.0 / max(ext, vec3<f32>(1e-4));
    let ro_l = (ro_w - center) * inv_ext;
    let rd_l = rd_w * inv_ext;

    let hit = intersect_aabb(ro_l, rd_l, vec3<f32>(-1.0, 0.0, -1.0), vec3<f32>(1.0, 1.0, 1.0));
    let t_start = max(hit.x, 0.0);
    let t_end = min(hit.y, max_t);
    if (t_start >= t_end) {
        return vec4<f32>(0.0);
    }

    let time = frame.camera_pos_time.w;
    let intensity = params.x;
    let smoke_amt = params.y;
    let heat_scale = params.z;
    let fade = params.w;
    let seed_vec = vec3<f32>(seed * 13.7, seed * 7.3, seed * 19.1);
    let wind_lean = clamp(lean.xz + frame.wind_vel_pad.xz * 0.14, vec2<f32>(-0.48), vec2<f32>(0.48));
    let sun_dir = frame.sun_dir_strength.xyz;

    let steps = 16;
    let dt = (t_end - t_start) / f32(steps);
    let char_scale = max((ext.x + ext.z) * 0.5, 0.10);
    let step_w = dt / char_scale;
    let feather_dist = max(ext.x * 0.32, 0.06);

    var radiance = vec3<f32>(0.0);
    var transmittance = 1.0;

    for (var i = 0; i < steps; i = i + 1) {
        if (transmittance < 0.02) {
            break;
        }
        let t = t_start + (f32(i) + jitter) * dt;
        let p = ro_l + rd_l * t;
        let h = clamp(p.y, 0.0, 1.0);

        let depth_soft = smoothstep(0.0, feather_dist, max_t - t);
        let box_soft = smoothstep(1.0, 0.78, max(abs(p.x), abs(p.z)))
            * smoothstep(1.0, 0.84, h)
            * smoothstep(0.0, 0.04, h);

        let bend = h * h * 0.75;
        let sway = vec2<f32>(
            sin(time * 6.2 + h * 5.8 + seed * 6.283) * 0.13,
            cos(time * 5.4 + h * 5.1 + seed * 4.173) * 0.13,
        ) * (0.2 + h);
        let p_bent = vec3<f32>(
            p.x - wind_lean.x * bend + sway.x,
            h,
            p.z - wind_lean.y * bend + sway.y,
        );

        let flow_p = vec3<f32>(p_bent.x * 2.9, h * 2.6 - time * 4.6, p_bent.z * 2.9) + seed_vec;
        let warp = vec2<f32>(
            fbm3(flow_p) - 0.5,
            fbm3(flow_p + vec3<f32>(19.4, 7.1, 11.3)) - 0.5,
        ) * mix(0.18, 0.58, h);
        let p_warp = vec3<f32>(p_bent.x + warp.x, h, p_bent.z + warp.y);

        let tongues = billow_fbm3(vec3<f32>(p_warp.x * 3.4, h * 3.4 - time * 6.8, p_warp.z * 3.4) + seed_vec);
        let r_xz = length(p_warp.xz);

        let base_profile = mix(0.58, 0.03, pow(h, 0.72)) * smoothstep(0.0, 0.11, h);
        let flame_shape = base_profile - r_xz + (tongues - 0.42) * mix(0.18, 0.56, h);
        let flame_density = smoothstep(-0.015, 0.12, flame_shape) * smoothstep(0.92, 0.52, h);

        let atten = depth_soft * box_soft * fade;

        if (flame_density > 1e-4) {
            let core_factor = smoothstep(0.06, 0.38, flame_shape) * (1.0 - smoothstep(0.14, 0.62, h));
            let flicker = 0.88 + 0.18 * sin(time * 15.0 + seed * 11.3 + h * 6.5);
            let temp_k = mix(1050.0, 3450.0, clamp(core_factor * 0.82 + tongues * 0.25, 0.0, 1.0))
                * heat_scale;
            let bb = blackbody_linear(temp_k);
            let emissive_power = (0.85 + core_factor * 3.8) * intensity * flicker;
            let fire_emit = bb * emissive_power * flame_density * atten;

            let fire_sigma = flame_density * 2.8 * atten;
            let step_alpha = 1.0 - exp(-fire_sigma * step_w * 1.45);
            radiance += transmittance * fire_emit * step_w * 2.25;
            transmittance *= (1.0 - step_alpha * 0.74);
        }

        if (smoke_amt > 0.02 && h > 0.48) {
            let smoke_h = smoothstep(0.48, 0.74, h) * smoothstep(1.0, 0.80, h);
            let smoke_r = mix(0.35, 0.70, (h - 0.48) / 0.52);
            let smoke_n = billow_fbm3(vec3<f32>(p_bent.x * 2.4, h * 2.2 - time * 1.8, p_bent.z * 2.4) + seed_vec + 41.0);
            let smoke_d = smoothstep(smoke_r, smoke_r - 0.30, length(p_bent.xz) - (smoke_n - 0.48) * 0.36)
                * smoke_h * smoke_amt * atten;
            if (smoke_d > 1e-4) {
                let sun_lit = clamp(dot(normalize(vec3<f32>(p_bent.x, 0.6, p_bent.z)), sun_dir) * 0.5 + 0.5, 0.0, 1.0);
                let under_glow = smoothstep(0.80, 0.48, h) * vec3<f32>(0.42, 0.09, 0.008) * intensity * 0.28;
                let soot_col = mix(vec3<f32>(0.007, 0.006, 0.006), vec3<f32>(0.026, 0.023, 0.021), sun_lit)
                    * (frame.sun_color_ambient.rgb * 0.7 + vec3<f32>(0.3))
                    + under_glow;
                let step_alpha = 1.0 - exp(-smoke_d * 2.2 * step_w * 1.25);
                radiance += transmittance * soot_col * step_alpha;
                transmittance *= (1.0 - step_alpha);
            }
        }
    }

    return vec4<f32>(radiance, clamp(1.0 - transmittance, 0.0, 1.0));
}

fn march_fireball(
    ro_w: vec3<f32>,
    rd_w: vec3<f32>,
    max_t: f32,
    center: vec3<f32>,
    ext: vec3<f32>,
    age_in: f32,
    lean: vec3<f32>,
    seed: f32,
    params: vec4<f32>,
    jitter: f32,
) -> vec4<f32> {
    let inv_ext = 1.0 / max(ext, vec3<f32>(1e-4));
    let ro_l = (ro_w - center) * inv_ext;
    let rd_l = rd_w * inv_ext;

    let hit = intersect_unit_sphere(ro_l, rd_l);
    let t_start = max(hit.x, 0.0);
    let t_end = min(hit.y, max_t);
    if (t_start >= t_end) {
        return vec4<f32>(0.0);
    }

    let age = clamp(age_in, 0.0, 1.0);
    let time = frame.camera_pos_time.w;
    let intensity = params.x;
    let heat_scale = params.z;
    let fade = params.w;
    let seed_vec = vec3<f32>(seed * 17.3, seed * 11.1, seed * 5.9);
    let char_ext = (ext.x + ext.y + ext.z) * 0.3333333;
    let feather_dist = max(char_ext * 0.28, 0.035);

    let lean_len = length(lean);
    let tail_dir = select(vec3<f32>(0.0, 1.0, 0.0), lean / max(lean_len, 1e-4), lean_len > 0.02);

    let steps = 14;
    let dt = (t_end - t_start) / f32(steps);
    let step_w = dt / max(char_ext, 0.07);
    var radiance = vec3<f32>(0.0);
    var transmittance = 1.0;

    for (var i = 0; i < steps; i = i + 1) {
        if (transmittance < 0.02) {
            break;
        }
        let t = t_start + (f32(i) + jitter) * dt;
        let p = ro_l + rd_l * t;
        let r = length(p);
        if (r >= 0.995) {
            continue;
        }
        let depth_soft = smoothstep(0.0, feather_dist, max_t - t);
        let edge_soft = smoothstep(1.0, 0.56, r);

        let along = dot(p, tail_dir);
        let perp = p - tail_dir * along;
        let t_along = clamp(along * 0.5 + 0.5, 0.0, 1.0);
        let taper = mix(1.02, 1.48, t_along * t_along);
        let p_comet = perp * taper + tail_dir * (along * 0.82);
        let r_comet = length(p_comet);

        // Advect in projectile-local coordinates so fast flight never strobes against world-space noise.
        let flow_p = p_comet * 3.0 - tail_dir * (time * 9.0) + seed_vec;
        let n = fbm3(flow_p);
        let b = billow_fbm3(flow_p * 1.45 - tail_dir * (time * 4.2));
        let turb = n * 0.46 + b * 0.54;

        let wake_bias = clamp(along * 0.14, -0.04, 0.16);
        let erode = age * 0.24;
        let d = (0.68 + wake_bias - erode) - r_comet + (turb - 0.50) * 0.30;
        let density = smoothstep(-0.02, 0.18, d) * edge_soft * depth_soft * fade;

        if (density > 1e-4) {
            let nose_r = length(p + tail_dir * 0.08);
            let inner_sun = smoothstep(0.42, 0.04, nose_r) * (1.0 - age * 0.45);
            let core = smoothstep(0.66, 0.10, r_comet) * (0.66 + 0.34 * n) * (1.0 - age * 0.50);
            let heat = clamp(
                (core * 0.72 + inner_sun * 0.48 + (1.0 - b) * 0.15) * heat_scale,
                0.08,
                1.0,
            );
            let col = warlock_fire_color(heat);
            let emit = col * (1.25 + core * 3.8 + inner_sun * 5.2) * intensity * density;

            let step_alpha = 1.0 - exp(-density * 2.8 * step_w * 1.45);
            radiance += transmittance * emit * step_w * 2.75;
            transmittance *= (1.0 - step_alpha * 0.72);
        }
    }

    return vec4<f32>(radiance, clamp((1.0 - transmittance) * 0.88, 0.0, 0.92));
}

fn march_explosion(
    ro_w: vec3<f32>,
    rd_w: vec3<f32>,
    max_t: f32,
    center: vec3<f32>,
    ext: vec3<f32>,
    age_in: f32,
    seed: f32,
    params: vec4<f32>,
    jitter: f32,
) -> vec4<f32> {
    let inv_ext = 1.0 / max(ext, vec3<f32>(1e-4));
    let ro_l = (ro_w - center) * inv_ext;
    let rd_l = rd_w * inv_ext;

    let hit = intersect_unit_sphere(ro_l, rd_l);
    let t_start = max(hit.x, 0.0);
    let t_end = min(hit.y, max_t);
    if (t_start >= t_end) {
        return vec4<f32>(0.0);
    }

    let age = clamp(age_in, 0.0, 1.0);
    let time = frame.camera_pos_time.w;
    let intensity = params.x;
    let smoke_amt = params.y;
    let heat_scale = params.z;
    let fade = params.w;
    let seed_vec = vec3<f32>(seed * 21.7, seed * 9.3, seed * 14.9);
    let sun_dir = frame.sun_dir_strength.xyz;
    let char_ext = (ext.x + ext.y + ext.z) * 0.3333333;
    let feather_dist = max(char_ext * 0.28, 0.12);

    // Keep shell_r inside the unit sphere so billowing turbulence always carves organic silhouettes.
    let shell_r = mix(0.42, 0.76, pow(age, 0.42));
    let life_t = 1.0 - smoothstep(0.50, 0.97, age);
    let life_fade = life_t * life_t * fade;
    let flash_energy = exp(-age * 5.2);
    let fire_energy = 1.0 - smoothstep(0.22, 0.80, age);
    let late_smoke = smoothstep(0.32, 0.85, age);

    let steps = 20;
    let dt = (t_end - t_start) / f32(steps);
    let step_w = dt / max(char_ext, 0.22);

    var radiance = vec3<f32>(0.0);
    var transmittance = 1.0;

    for (var i = 0; i < steps; i = i + 1) {
        if (transmittance < 0.015) {
            break;
        }
        let t = t_start + (f32(i) + jitter * 0.85) * dt;
        let p = ro_l + rd_l * t;
        let r = length(p);
        if (r >= 0.995) {
            continue;
        }

        let depth_soft = smoothstep(0.0, feather_dist, max_t - t);
        let edge_soft = smoothstep(1.0, 0.62, r);
        let radial_dir = p / max(r, 1e-4);

        let world_p = ro_w + rd_w * t;
        let wind_drift = frame.wind_vel_pad.xz * (time * 0.10);
        // Transition into shared world-space billows as the blast cools so overlapping lobes fuse seamlessly.
        let advect = radial_dir * (age * 1.35) + vec3<f32>(0.0, age * 0.90 + time * 0.32, 0.0);
        let local_q = p * 2.80 - advect + seed_vec * 0.28;
        let world_q = (world_p - vec3<f32>(wind_drift.x, age * 0.90 + time * 0.45, wind_drift.y)) * 2.30;
        let q0 = mix(local_q, world_q, mix(0.32, 0.86, late_smoke));
        let warp = (vec3<f32>(
            vnoise3(q0),
            vnoise3(q0 + vec3<f32>(11.3, 4.7, 19.1)),
            vnoise3(q0 + vec3<f32>(23.1, 17.9, 5.3)),
        ) - vec3<f32>(0.5)) * 0.62;
        let q = q0 + warp;
        let billow = billow_fbm3(q);
        let fine = vnoise3(q * 2.4 + vec3<f32>(0.0, -time * 1.1, 0.0));
        let cauliflower = billow * 0.70 + fine * 0.30;

        let disp_amp = mix(0.46, 0.66, late_smoke);
        let displaced_r = r - (cauliflower - 0.46) * disp_amp;
        let radial_taper = mix(1.0, pow(clamp(1.0 - r, 0.0, 1.0), 0.75) * 1.35, late_smoke);
        let late_erode = smoothstep(0.18 * late_smoke, 0.42 * late_smoke + 0.08, cauliflower);
        let cloud_mask = smoothstep(shell_r + 0.14, shell_r - 0.24, displaced_r)
            * edge_soft * depth_soft * life_fade * radial_taper * late_erode;

        if (cloud_mask <= 1e-4) {
            continue;
        }

        let norm_r = clamp(r / max(shell_r, 0.12), 0.0, 1.4);

        let crevice = pow(clamp(1.0 - billow, 0.0, 1.0), 1.55);
        let core_heat = pow(clamp(1.0 - norm_r * 0.86, 0.0, 1.0), 1.30);
        let fire_field = (core_heat * 0.92 + crevice * 0.95 * (1.0 - norm_r * 0.30)) * fire_energy
            + flash_energy * (1.0 - norm_r * 0.56) * (0.62 + 0.38 * crevice);

        let fire_intensity = smoothstep(0.28, 0.94, fire_field);
        let temp_k = (mix(950.0, 3150.0, clamp(fire_intensity, 0.0, 1.0)) + flash_energy * 850.0)
            * heat_scale;
        let bb = blackbody_linear(temp_k);
        let fire_emit = bb * pow(fire_intensity, 1.35) * (3.6 + flash_energy * 3.8) * intensity * cloud_mask;

        let soot_build = smoothstep(0.06, 0.32, age) * smoke_amt;
        let soot_thin = 1.0 - smoothstep(0.40, 0.92, age) * 0.76;
        let lobe_soot = smoothstep(0.26, 0.75, billow);
        let soot_density = cloud_mask * mix(0.30, 1.65, soot_build) * soot_thin * (0.32 + 0.68 * lobe_soot);

        let sun_occ = clamp(1.0 - billow_fbm3(q + sun_dir * 0.42) * 0.78, 0.15, 1.0);
        let ndl = clamp(dot(radial_dir, sun_dir) * 0.5 + 0.5, 0.0, 1.0);
        let rim = pow(1.0 - abs(dot(radial_dir, -rd_w)), 2.2);

        let internal_glow = vec3<f32>(1.0, 0.24, 0.012)
            * exp(-norm_r * 2.0)
            * (0.22 + crevice * 1.25)
            * (fire_energy * 1.35 + 0.10)
            * intensity * 0.52;

        let smoke_albedo = mix(
            vec3<f32>(0.011, 0.010, 0.0095),
            vec3<f32>(0.046, 0.040, 0.035),
            ndl * sun_occ,
        );
        let smoke_lit = smoke_albedo * (frame.sun_color_ambient.rgb * 0.85 + vec3<f32>(0.18))
            + vec3<f32>(0.022, 0.018, 0.015) * rim * ndl
            + internal_glow;

        let sigma_t = soot_density * 2.9 + fire_intensity * 1.45;
        let step_alpha = 1.0 - exp(-sigma_t * step_w * 1.9);

        radiance += transmittance * (fire_emit * step_w * 2.9 + smoke_lit * step_alpha);
        transmittance *= (1.0 - step_alpha);
    }

    return vec4<f32>(radiance, clamp(1.0 - transmittance, 0.0, 1.0));
}

fn march_smoke(
    ro_w: vec3<f32>,
    rd_w: vec3<f32>,
    max_t: f32,
    center: vec3<f32>,
    ext: vec3<f32>,
    age_in: f32,
    lean: vec3<f32>,
    seed: f32,
    params: vec4<f32>,
    jitter: f32,
) -> vec4<f32> {
    let inv_ext = 1.0 / max(ext, vec3<f32>(1e-4));
    let ro_l = (ro_w - center) * inv_ext;
    let rd_l = rd_w * inv_ext;

    let hit = intersect_unit_sphere(ro_l, rd_l);
    let t_start = max(hit.x, 0.0);
    let t_end = min(hit.y, max_t);
    if (t_start >= t_end) {
        return vec4<f32>(0.0);
    }

    let age = clamp(age_in, 0.0, 1.0);
    let time = frame.camera_pos_time.w;
    let soot_shade = clamp(params.x, 0.6, 2.8);
    let opacity_scale = params.y;
    let under_heat = params.z;
    let fade_t = 1.0 - smoothstep(0.42, 0.97, age);
    let fade = params.w * fade_t * fade_t * smoothstep(0.0, 0.08, age + 0.04);
    let seed_vec = vec3<f32>(seed * 15.1, seed * 6.7, seed * 23.3);
    let sun_dir = frame.sun_dir_strength.xyz;
    let char_ext = (ext.x + ext.y + ext.z) * 0.3333333;
    let feather_dist = max(char_ext * 0.32, 0.05);

    let steps = 12;
    let dt = (t_end - t_start) / f32(steps);
    let step_w = dt / max(char_ext, 0.09);

    var radiance = vec3<f32>(0.0);
    var transmittance = 1.0;

    for (var i = 0; i < steps; i = i + 1) {
        if (transmittance < 0.03) {
            break;
        }
        let t = t_start + (f32(i) + jitter) * dt;
        let p = ro_l + rd_l * t;
        let p_sh = vec3<f32>(p.x - lean.x * p.y * 0.34, p.y, p.z - lean.z * p.y * 0.34);
        let r = length(p_sh);
        if (r >= 0.995) {
            continue;
        }
        let depth_soft = smoothstep(0.0, feather_dist, max_t - t);
        let world_p = ro_w + rd_w * t;
        let wind_drift = frame.wind_vel_pad.xz * (time * 0.10);
        // Shared world-space advected turbulence unifies overlapping puffs into one billowing cloud.
        let world_q = (world_p - vec3<f32>(wind_drift.x, time * 0.50 + age * 0.42, wind_drift.y)) * 1.48;
        let local_q = p_sh * 1.9 - vec3<f32>(0.0, time * 0.45 + age * 0.55, 0.0) + seed_vec * 0.30;
        let world_billow = billow_fbm3(world_q);
        let fine_wisp = fbm3(world_q * 2.15 + local_q * 0.32);
        let puff = world_billow * 0.68 + fine_wisp * 0.32;

        let radial_core = pow(clamp(1.0 - r, 0.0, 1.0), 1.45);
        let edge_erode = smoothstep(0.22, 0.78, puff + radial_core * 0.62 - r * 0.30);
        let outer_soft = smoothstep(1.0, 0.56, r);
        let d = radial_core * edge_erode * outer_soft * depth_soft * fade * opacity_scale;
        if (d <= 1e-4) {
            continue;
        }

        let radial_dir = p_sh / max(r, 1e-4);
        let sun_occ = clamp(1.0 - billow_fbm3(world_q + sun_dir * 0.52) * 0.72, 0.20, 1.0);
        let ndl = clamp(dot(radial_dir, sun_dir) * 0.5 + 0.5, 0.0, 1.0);
        let top_bias = clamp(p_sh.y * 0.5 + 0.5, 0.0, 1.0);

        let slate_lift = max(soot_shade - 1.5, 0.0) * 0.016;
        let core_soot = mix(
            vec3<f32>(0.013, 0.012, 0.011) + vec3<f32>(slate_lift * 0.92, slate_lift * 0.90, slate_lift * 0.88),
            vec3<f32>(0.056, 0.050, 0.044) * soot_shade,
            (ndl * 0.66 + top_bias * 0.34) * sun_occ,
        );
        let edge_ash = vec3<f32>(0.072, 0.064, 0.056) * soot_shade * (0.45 + 0.55 * sun_occ);
        let base_soot = mix(core_soot, edge_ash, (1.0 - radial_core) * 0.32);

        let under_glow = vec3<f32>(0.90, 0.22, 0.015)
            * smoothstep(0.35, -0.75, p_sh.y)
            * (1.0 - r * 0.42)
            * min(under_heat, 1.0) * (1.0 - age * 0.72) * 0.45;
        let core_fire = clamp(under_heat - 1.0, 0.0, 1.5);
        let ember_scatter = vec3<f32>(1.0, 0.36, 0.022)
            * (radial_core * 0.76 + (1.0 - world_billow) * 0.48)
            * core_fire * (1.0 - age * 0.60) * 1.10;

        let smoke_col = base_soot * (frame.sun_color_ambient.rgb * 0.8 + vec3<f32>(0.22))
            + under_glow + ember_scatter;
        let step_alpha = 1.0 - exp(-d * 2.5 * step_w * 1.55);
        radiance += transmittance * smoke_col * step_alpha;
        transmittance *= (1.0 - step_alpha);
    }

    return vec4<f32>(radiance, clamp(1.0 - transmittance, 0.0, 1.0));
}

fn march_flame_ribbon(
    ro_w: vec3<f32>,
    rd_w: vec3<f32>,
    max_t: f32,
    center: vec3<f32>,
    half_seg: vec3<f32>,
    age_start: f32,
    age_end: f32,
    params: vec4<f32>,
    jitter: f32,
) -> vec4<f32> {
    let seg = half_seg * 2.0;
    let seg_len = length(seg);
    if (seg_len < 1e-4) {
        return vec4<f32>(0.0);
    }
    let seg_dir = seg / seg_len;
    let pos_a = center - half_seg;

    let intensity = params.x;
    let radius_base = max(params.y, 0.03);
    let heat_scale = params.z;
    let fade = params.w;
    if (fade <= 1e-4) {
        return vec4<f32>(0.0);
    }

    let is_nose = age_start <= 0.001;
    let overlap_w = min(0.085, seg_len * 0.34);
    let bound_r = radius_base * 2.75;
    let front_pad = select(overlap_w, radius_base * 1.25, is_nose);
    let back_pad = overlap_w;
    let half_len = seg_len * 0.5;

    let up_ref = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(seg_dir.y) > 0.9);
    let u_axis = normalize(cross(seg_dir, up_ref));
    let v_axis = cross(seg_dir, u_axis);

    let rel_o = ro_w - center;
    let ro_b = vec3<f32>(dot(rel_o, seg_dir), dot(rel_o, u_axis), dot(rel_o, v_axis));
    let rd_b = vec3<f32>(dot(rd_w, seg_dir), dot(rd_w, u_axis), dot(rd_w, v_axis));

    let hit = intersect_aabb(
        ro_b,
        rd_b,
        vec3<f32>(-half_len - front_pad, -bound_r, -bound_r),
        vec3<f32>(half_len + back_pad, bound_r, bound_r),
    );
    let t_start = max(hit.x, 0.0);
    let t_end = min(hit.y, max_t);
    if (t_start >= t_end) {
        return vec4<f32>(0.0);
    }

    let time = frame.camera_pos_time.w;
    let feather_dist = max(radius_base * 0.42, 0.025);
    let steps = 16;
    let dt = (t_end - t_start) / f32(steps);
    let step_w = dt / max(radius_base * 2.0, 0.07);

    var radiance = vec3<f32>(0.0);
    var transmittance = 1.0;

    for (var i = 0; i < steps; i = i + 1) {
        if (transmittance < 0.02) {
            break;
        }
        let t = t_start + (f32(i) + jitter) * dt;
        let world_p = ro_w + rd_w * t;
        let rel_a = world_p - pos_a;
        let d_along = dot(rel_a, seg_dir);
        let s_raw = d_along / seg_len;
        let u = clamp(mix(age_start, age_end, s_raw), 0.0, 1.0);

        // Partition-of-unity overlap across interior joints fuses consecutive segments with zero brightness seam.
        let w_start = select(smoothstep(-overlap_w, overlap_w, d_along), 1.0, is_nose);
        let w_end = 1.0 - smoothstep(seg_len - overlap_w, seg_len + overlap_w, d_along);
        let axial_w = w_start * w_end;
        if (axial_w <= 1e-4) {
            continue;
        }

        let d_proj = select(d_along, max(d_along, 0.0), is_nose);
        let closest = pos_a + seg_dir * d_proj;
        let radial_vec = world_p - closest;
        let raw_r = length(radial_vec);
        if (raw_r >= bound_r) {
            continue;
        }

        let depth_soft = smoothstep(0.0, feather_dist, max_t - t);
        let bound_soft = smoothstep(bound_r, bound_r * 0.62, raw_r);

        let flow_coarse = world_p * 3.6 - vec3<f32>(0.0, time * 4.6, 0.0) - seg_dir * (time * 3.0);
        let flow_fine = world_p * 7.8 - vec3<f32>(0.0, time * 7.4, 0.0) - seg_dir * (time * 5.2);
        let flutter_amp = radius_base * mix(0.28, 1.55, pow(u, 0.65));
        let rise_offset = vec3<f32>(0.0, radius_base * (u * u * 1.05), 0.0);
        let warp = vec3<f32>(
            fbm3(flow_coarse) - 0.5,
            fbm3(flow_coarse + vec3<f32>(17.3, 9.1, 29.7)) - 0.5,
            fbm3(flow_coarse + vec3<f32>(31.1, 21.7, 11.3)) - 0.5,
        ) * (flutter_amp * 1.90);

        let warped_radial = radial_vec - rise_offset + warp;
        let r_dist = length(warped_radial);
        let licks = billow_fbm3(flow_fine + warp * 2.2);
        let wisps = fbm3(flow_fine * 1.55 + vec3<f32>(7.1, -time * 3.4, 13.7));
        let flame_tex = licks * 0.66 + wisps * 0.34;

        let nose_profile = mix(0.74, 1.02, smoothstep(0.0, 0.16, u));
        let tail_taper = 1.0 - smoothstep(0.18, 0.94, u) * 0.85;
        let local_r = radius_base * nose_profile * tail_taper;
        let tongue_carve = (flame_tex - 0.46) * radius_base * mix(0.58, 1.55, u);
        let tail_erode = smoothstep(0.32, 0.94, u) * (radius_base * 0.65);

        let norm_sdf = ((local_r + tongue_carve - tail_erode) - r_dist) / radius_base;
        let tail_t = 1.0 - smoothstep(0.46, 0.95, u);
        let tail_fade = tail_t * tail_t;
        // Modulate density with fine turbulent wisps so internal flame filaments stay textured rather than solid.
        let wisp_mod = mix(0.50, 1.22, flame_tex);
        let density = smoothstep(-0.02, 0.26, norm_sdf)
            * wisp_mod * tail_fade * bound_soft * depth_soft * fade * axial_w;

        if (density > 1e-4) {
            let core_radial = smoothstep(0.08, 0.48, norm_sdf)
                * (0.45 + 0.55 * smoothstep(0.24, 0.78, licks));
            let core = core_radial * (1.0 - smoothstep(0.06, 0.58, u));
            let mid_heat = smoothstep(0.01, 0.36, norm_sdf) * (1.0 - smoothstep(0.24, 0.88, u));
            let flicker = 0.88 + 0.18 * sin(time * 18.0 + dot(world_p, vec3<f32>(8.1, 5.7, 7.3)));

            let heat_t = clamp(core * 0.82 + mid_heat * 0.36 + (licks - 0.44) * 0.24, 0.0, 1.0);
            let temp_k = mix(1020.0, 3550.0, heat_t) * heat_scale;
            let bb = blackbody_linear(temp_k);

            let soot_mix = smoothstep(0.55, 0.95, u) * smoothstep(0.30, 0.04, core);
            let emissive_power = (0.64 + mid_heat * 1.15 + core * 3.15) * intensity * flicker;
            let fire_emit = bb * emissive_power * density * (1.0 - soot_mix * 0.58);
            let soot_col = vec3<f32>(0.011, 0.008, 0.007) * soot_mix;

            let fire_sigma = density * 2.55;
            let step_alpha = 1.0 - exp(-fire_sigma * step_w * 1.30);
            radiance += transmittance * (fire_emit * step_w * 1.85 + soot_col * step_alpha);
            transmittance *= (1.0 - step_alpha * 0.72);
        }
    }

    return vec4<f32>(radiance, clamp(1.0 - transmittance, 0.0, 1.0));
}

fn march_magic_blast(
    ro_w: vec3<f32>,
    rd_w: vec3<f32>,
    max_t: f32,
    center: vec3<f32>,
    ext: vec3<f32>,
    age_in: f32,
    lean: vec3<f32>,
    seed: f32,
    params: vec4<f32>,
    jitter: f32,
) -> vec4<f32> {
    let inv_ext = 1.0 / max(ext, vec3<f32>(1e-4));
    let ro_l = (ro_w - center) * inv_ext;
    let rd_l = rd_w * inv_ext;

    let hit = intersect_unit_sphere(ro_l, rd_l);
    let t_start = max(hit.x, 0.0);
    let t_end = min(hit.y, max_t);
    if (t_start >= t_end) {
        return vec4<f32>(0.0);
    }

    let age = clamp(age_in, 0.0, 1.0);
    let time = frame.camera_pos_time.w;
    let intensity = params.x;
    let flash_boost = params.y;
    let heat_scale = params.z;
    let fade = params.w;
    let seed_vec = vec3<f32>(seed * 23.1, seed * 11.7, seed * 17.3);
    let char_ext = (ext.x + ext.y + ext.z) * 0.3333333;
    let feather_dist = max(char_ext * 0.28, 0.10);

    let flow_dir = normalize(lean + vec3<f32>(0.0, 0.65, 0.0));
    let shell_r = mix(0.44, 0.88, pow(age, 0.36));
    let life_t = 1.0 - smoothstep(0.56, 0.97, age);
    let life_fade = life_t * life_t * fade;
    let flash_energy = exp(-age * 9.5) * flash_boost;
    let erode = smoothstep(0.18, 0.92, age);

    let steps = 20;
    let dt = (t_end - t_start) / f32(steps);
    let step_w = dt / max(char_ext, 0.22);

    var radiance = vec3<f32>(0.0);
    var transmittance = 1.0;

    for (var i = 0; i < steps; i = i + 1) {
        if (transmittance < 0.03) {
            break;
        }
        let t = t_start + (f32(i) + jitter * 0.85) * dt;
        let p = ro_l + rd_l * t;
        let r = length(p);
        if (r >= 0.995) {
            continue;
        }

        let depth_soft = smoothstep(0.0, feather_dist, max_t - t);
        let edge_soft = smoothstep(1.0, 0.52, r);
        let radial_dir = p / max(r, 1e-4);

        let advect = radial_dir * (age * 2.25 + time * 0.70)
            + flow_dir * (age * 1.75 + time * 2.10);
        let q0 = p * 2.85 - advect + seed_vec * 0.45;
        let warp = (vec3<f32>(
            fbm3(q0),
            fbm3(q0 + vec3<f32>(13.7, 5.1, 21.3)),
            fbm3(q0 + vec3<f32>(27.9, 17.3, 9.7)),
        ) - vec3<f32>(0.5)) * mix(0.48, 0.95, age);
        let q = q0 + warp;
        let licks = billow_fbm3(q);
        let fine = fbm3(q * 2.35 - flow_dir * (time * 3.6));
        let flame_tex = licks * 0.68 + fine * 0.32;

        let disp_r = r - (flame_tex - 0.48) * mix(0.46, 0.78, erode);
        let wisp_cut = smoothstep(0.20 + erode * 0.36, 0.54 + erode * 0.34, flame_tex);
        let fire_d = smoothstep(shell_r + 0.12, shell_r - 0.24, disp_r)
            * wisp_cut * edge_soft * depth_soft * life_fade;
        if (fire_d <= 1e-4) {
            continue;
        }

        let norm_r = clamp(r / max(shell_r, 0.12), 0.0, 1.35);
        let core_heat = pow(clamp(1.0 - norm_r * 0.96, 0.0, 1.0), 1.45);
        let ridge_heat = clamp(1.0 - licks, 0.0, 1.0) * 0.42 + fine * 0.26;
        let cool_down = smoothstep(0.26, 0.95, age) * 0.46;
        let heat = clamp(
            (core_heat * 0.78 + ridge_heat * 0.42 - cool_down) * heat_scale
                + flash_energy * (1.0 - norm_r * 0.58) * 0.55,
            0.03,
            1.0,
        );

        let col = warlock_fire_color(heat);
        let power = (0.52 + core_heat * 1.25 + flash_energy * 1.65) * intensity;
        let emit = col * power * fire_d;

        let step_alpha = 1.0 - exp(-fire_d * 1.55 * step_w * 1.35);
        radiance += transmittance * emit * step_w * 1.62;
        transmittance *= (1.0 - step_alpha * 0.52);
    }

    return vec4<f32>(radiance, clamp((1.0 - transmittance) * 0.68, 0.0, 0.78));
}

fn march_flame_crown(
    ro_w: vec3<f32>,
    rd_w: vec3<f32>,
    max_t: f32,
    center: vec3<f32>,
    ext: vec3<f32>,
    age_in: f32,
    lean: vec3<f32>,
    seed: f32,
    params: vec4<f32>,
    jitter: f32,
) -> vec4<f32> {
    let inv_ext = 1.0 / max(ext, vec3<f32>(1e-4));
    let ro_l = (ro_w - center) * inv_ext;
    let rd_l = rd_w * inv_ext;

    let hit = intersect_aabb(ro_l, rd_l, vec3<f32>(-1.0, 0.0, -1.0), vec3<f32>(1.0, 1.0, 1.0));
    let t_start = max(hit.x, 0.0);
    let t_end = min(hit.y, max_t);
    if (t_start >= t_end) {
        return vec4<f32>(0.0);
    }

    let age = clamp(age_in, 0.0, 1.0);
    let time = frame.camera_pos_time.w;
    let ring_radius = max(lean.x, 0.15);
    let band_thickness = max(lean.y, 0.12);
    let skirt_frac = clamp(lean.z, 0.0, 0.4);
    let intensity = params.x;
    let veil_strength = params.y;
    let flare_out = params.z;
    let fade = params.w;
    if (fade <= 1e-4) {
        return vec4<f32>(0.0);
    }

    let seed_vec = vec3<f32>(seed * 19.3, seed * 7.9, seed * 13.1);
    let feather_dist = 0.16;

    let steps = 24;
    let dt = (t_end - t_start) / f32(steps);
    let step_w = dt / max(band_thickness, 0.20);

    var radiance = vec3<f32>(0.0);
    var transmittance = 1.0;

    for (var i = 0; i < steps; i = i + 1) {
        if (transmittance < 0.04) {
            break;
        }
        let t = t_start + (f32(i) + jitter * 0.85) * dt;
        let p_w = ro_w + rd_w * t;
        let h_raw = (p_w.y - center.y) / max(ext.y, 0.10);
        if (h_raw <= 0.0 || h_raw >= 1.0) {
            continue;
        }

        let d_xz = p_w.xz - center.xz;
        let r_w = length(d_xz);
        let h_eff = clamp((h_raw - skirt_frac) / max(1.0 - skirt_frac, 0.2), 0.0, 1.0);
        let r_shell = ring_radius + h_eff * flare_out;
        if (abs(r_w - r_shell) > band_thickness * 1.45) {
            continue;
        }

        let depth_soft = smoothstep(0.0, feather_dist, max_t - t);
        let base_soft = smoothstep(0.0, max(skirt_frac, 0.05), h_raw);
        let top_soft = smoothstep(1.0, 0.80, h_raw);

        let theta = atan2(d_xz.y, d_xz.x);
        let ring_dir = vec2<f32>(cos(theta), sin(theta));

        let ang_p1 = vec3<f32>(ring_dir * 4.4, h_eff * 2.4 - time * 6.2) + seed_vec;
        let ang_p2 = vec3<f32>(
            cos(theta * 2.0 + 1.1) * 3.8,
            sin(theta * 2.0 + 1.1) * 3.8,
            h_eff * 4.2 - time * 8.8,
        ) + seed_vec * 1.6;
        let ridge1 = billow_fbm3(ang_p1);
        let ridge2 = 1.0 - abs(vnoise3(ang_p2) * 2.0 - 1.0);

        let tooth_a = abs(fract(theta * 2.2281692 + seed + (ridge1 - 0.5) * 0.32) * 2.0 - 1.0);
        let tooth_b = abs(fract(theta * 3.5014087 - seed * 1.7 + (ridge2 - 0.5) * 0.38) * 2.0 - 1.0);
        let jagged = max(pow(tooth_a, 1.35) * 0.86, pow(tooth_b, 1.55) * 0.66);
        let spire = clamp(jagged * 0.74 + ridge1 * 0.26, 0.0, 1.0);

        let r_target = r_shell + (ridge1 - 0.5) * band_thickness * 0.30;
        let dr = r_w - r_target;
        let rw = select(band_thickness * 0.62, band_thickness * 0.36, dr > 0.0)
            * mix(0.84, 1.18, h_eff);
        let radial_mask = exp(-pow(dr / max(rw * 0.54, 0.035), 2.0));
        let shell_w = radial_mask * depth_soft * fade;
        if (shell_w <= 1e-4) {
            continue;
        }

        let tooth_top = 0.04 + spire * 0.58;
        let ground_hug = smoothstep(0.0, 0.08, h_eff) * base_soft;
        let tooth_mask = smoothstep(tooth_top + 0.04, tooth_top - 0.05, h_eff) * ground_hug;
        let tooth_rel_h = clamp(h_eff / max(tooth_top, 0.08), 0.0, 1.0);
        // Modulate root heat and luminance by spire height so valleys dip to vivid tangerine instead of forming a uniform white hoop.
        let spire_boost = 0.52 + 0.48 * spire;
        let tooth_heat = clamp(
            pow(1.0 - tooth_rel_h, 0.90) * 0.68 * spire_boost + 0.18 + (1.0 - age) * 0.08,
            0.12,
            0.90,
        );
        let tooth_col = warlock_fire_color(tooth_heat);
        let tooth_emit = tooth_col
            * (0.85 + (1.0 - tooth_rel_h) * 1.15)
            * spire_boost
            * intensity
            * tooth_mask;

        let veil_noise = fbm3(
            vec3<f32>(ring_dir * 3.1, h_eff * 2.4 - time * 3.6) + seed_vec + vec3<f32>(19.0),
        );
        let veil_h = smoothstep(0.04, 0.22, h_eff) * pow(max(1.0 - h_eff, 0.0), 1.45) * top_soft;
        let veil_mask = veil_h * (0.55 + 0.45 * veil_noise) * veil_strength;
        let veil_col = mix(
            vec3<f32>(1.0, 0.34, 0.004),
            vec3<f32>(0.68, 0.16, 0.002),
            smoothstep(0.15, 0.85, h_eff),
        );
        let veil_emit = veil_col * (0.58 + (1.0 - h_eff) * 0.58) * intensity * 0.52 * veil_mask;

        let total_d = (tooth_mask * 1.05 + veil_mask * 0.42) * shell_w;
        if (total_d <= 1e-4) {
            continue;
        }

        let step_alpha = 1.0 - exp(-total_d * step_w * 0.95);
        radiance += transmittance * (tooth_emit + veil_emit) * shell_w * step_w * 1.15;
        transmittance *= (1.0 - step_alpha * 0.24);
    }

    // Keep crown alpha low and fade-coupled so fading mist never darkens terrain into a grey ring.
    return vec4<f32>(radiance, clamp((1.0 - transmittance) * 0.14 * fade, 0.0, 0.18));
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let vp = frame.viewport_near_far.xy;
    let px = clamp(
        vec2<i32>(in.clip_position.xy),
        vec2<i32>(0, 0),
        vec2<i32>(i32(vp.x) - 1, i32(vp.y) - 1),
    );
    let scene_z = textureLoad(t_depth, px, 0);

    let ndc_xy = vec2<f32>(
        (in.clip_position.x / vp.x) * 2.0 - 1.0,
        1.0 - (in.clip_position.y / vp.y) * 2.0,
    );
    let ro = frame.camera_pos_time.xyz;
    let clip_mid = frame.inv_view_proj * vec4<f32>(ndc_xy, 0.5, 1.0);
    let mid_world = clip_mid.xyz / clip_mid.w;
    let rd = normalize(mid_world - ro);

    var max_t = 1e5;
    if (scene_z < 0.99999) {
        let clip_scene = frame.inv_view_proj * vec4<f32>(ndc_xy, scene_z, 1.0);
        let scene_world = clip_scene.xyz / clip_scene.w;
        max_t = length(scene_world - ro);
    }

    let jitter = ign(in.clip_position.xy + fract(frame.camera_pos_time.w * 7.13) * 37.0);
    let center = in.center_kind.xyz;
    let kind = in.center_kind.w;
    let ext = in.extents_age.xyz;
    let age = in.extents_age.w;
    let lean = in.lean_seed.xyz;
    let seed = in.lean_seed.w;

    var res: vec4<f32>;
    if (kind < 0.5) {
        res = march_flame(ro, rd, max_t, center, ext, lean, seed, in.params, jitter);
    } else if (kind < 1.5) {
        res = march_fireball(ro, rd, max_t, center, ext, age, lean, seed, in.params, jitter);
    } else if (kind < 2.5) {
        res = march_explosion(ro, rd, max_t, center, ext, age, seed, in.params, jitter);
    } else if (kind < 3.5) {
        res = march_smoke(ro, rd, max_t, center, ext, age, lean, seed, in.params, jitter);
    } else if (kind < 4.5) {
        res = march_flame_ribbon(ro, rd, max_t, center, lean, age, seed, in.params, jitter);
    } else if (kind < 5.5) {
        res = march_magic_blast(ro, rd, max_t, center, ext, age, lean, seed, in.params, jitter);
    } else {
        res = march_flame_crown(ro, rd, max_t, center, ext, age, lean, seed, in.params, jitter);
    }

    if (res.a < 1e-4 && max(res.r, max(res.g, res.b)) < 1e-4) {
        discard;
    }
    return res;
}
