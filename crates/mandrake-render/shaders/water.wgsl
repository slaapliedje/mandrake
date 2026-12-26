@group(3) @binding(4)
var t_ripple: texture_2d<f32>;

@group(3) @binding(5)
var t_waves: texture_2d_array<f32>;

@group(3) @binding(6)
var s_waves: sampler;

@group(3) @binding(7)
var t_fetch: texture_2d<f32>;

@group(3) @binding(11)
var t_smooth_floor: texture_2d<f32>;

@group(3) @binding(12)
var s_clamp_linear: sampler;

struct GerstnerSwell {
    disp_m: vec3<f32>,
    slope_xz: vec2<f32>,
    unshoaled_dy_m: f32,
    has_unshoaled: bool,
};

struct GerstnerWaveAcc {
    dy_m: f32,
    dxz_m: vec2<f32>,
    slope_num: vec2<f32>,
    jac_h: f32,
    unit_dy: f32,
};

fn add_gerstner_component(
    acc_in: GerstnerWaveAcc,
    pos_m: vec2<f32>,
    t: f32,
    amp_m: f32,
    steepness: f32,
    wavelength_m: f32,
    ang: f32,
    weight: f32,
) -> GerstnerWaveAcc {
    let d = vec2<f32>(cos(ang), sin(ang));
    let k = WATER_TAU / wavelength_m;
    let omega = sqrt(WATER_G * k);
    let a = amp_m * weight;
    let q_h = min(steepness * a, 0.26 / k);
    let phase_t = fract(t * (omega / WATER_TAU)) * WATER_TAU;
    let phi = k * dot(d, pos_m) - phase_t;
    let s = sin(phi);
    let c = cos(phi);
    var acc = acc_in;
    acc.dy_m += a * s;
    acc.dxz_m += d * (q_h * c);
    acc.slope_num += d * (k * a * c);
    acc.jac_h -= k * q_h * s;
    acc.unit_dy += weight * s;
    return acc;
}

fn gerstner_depth_envelope(depth_render: f32) -> f32 {
    if (depth_render <= 0.0) {
        return 0.0;
    }
    let per_cell = max(water.fetch.z, 0.2);
    return smoothstep(0.04, 0.55, depth_render * per_cell);
}

fn wave_scale(depth: f32) -> f32 {
    if (water.grid.w <= 0.0) {
        return 1.0;
    }
    return clamp(depth / water.grid.w, 0.0, 1.0);
}

fn water_grid(world: vec3<f32>) -> vec2<f32> {
    return vec2<f32>(
        (water.grid.x - world.x) * water.grid.z,
        (world.z + water.grid.y) * water.grid.z,
    );
}

fn min_depth() -> f32 {
    return water.reflection_extra.w;
}

fn smooth_floor_sample(cr_in: vec2<f32>) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(t_smooth_floor));
    let uv = (clamp(cr_in * 4.0, vec2<f32>(0.0), dims - vec2<f32>(1.0)) + vec2<f32>(0.5)) / dims;
    return textureSampleLevel(t_smooth_floor, s_clamp_linear, uv, 0.0);
}

fn smooth_floor(cr_in: vec2<f32>) -> f32 {
    return smooth_floor_sample(cr_in).x;
}

fn eval_gerstner_swell(world_xz: vec2<f32>, depth_render: f32, fetch_r: f32) -> GerstnerSwell {
    if (water.swell_wave.x <= 1.0e-4 || water.fft.x < 0.5) {
        return GerstnerSwell(vec3<f32>(0.0), vec2<f32>(0.0), 0.0, true);
    }
    let per_cell = max(water.fetch.z, 0.2);
    let pos_m = world_xz * per_cell;
    let shore_cfg = clamp(water.flow_foam.w, 0.0, 1.0);
    var sf = vec4<f32>(0.0);
    if (shore_cfg > 1.0e-4) {
        sf = smooth_floor_sample(water_grid(vec3<f32>(world_xz.x, 0.0, world_xz.y)));
    }
    let wind_blend = clamp(water.falloff.w, 0.0, 1.0);
    let open_gate = mix(1.0, wind_blend * smoothstep(8.0, 34.0, max(sf.y, 0.0)), shore_cfg);
    let fetch_m = select(120.0, max(exp2(fetch_r * FETCH_LOG2_MAX) - 1.0, 0.05), water.fetch.x >= 0.5);
    let amp_open_u = water.swell_wave.x * smoothstep(10.0, 58.0, fetch_m) * open_gate;
    let theta_base = water.swell_wave.w;
    let shore_mag = length(sf.zw);
    let onshore_dir = sf.zw / max(shore_mag, 1.0e-4);
    let wind_dot = dot(vec2<f32>(cos(theta_base), sin(theta_base)), onshore_dir);
    let wind_exp = mix(1.0, 0.55 + 0.45 * clamp(0.5 + 0.5 * wind_dot, 0.0, 1.0), wind_blend);
    let amp_shore_u = water.swell_wave.x * (shore_cfg * shore_mag * wind_exp);
    if (amp_open_u + amp_shore_u <= 1.0e-4) {
        return GerstnerSwell(vec3<f32>(0.0), vec2<f32>(0.0), 0.0, true);
    }
    if (depth_render <= 0.0) {
        return GerstnerSwell(vec3<f32>(0.0), vec2<f32>(0.0), 0.0, false);
    }
    let depth_env = smoothstep(0.04, 0.55, depth_render * per_cell);
    if ((amp_open_u + amp_shore_u) * depth_env <= 1.0e-4) {
        return GerstnerSwell(vec3<f32>(0.0), vec2<f32>(0.0), 0.0, false);
    }
    let l0 = max(water.swell_wave.y, 2.0);
    let steepness = clamp(water.swell_wave.z, 0.0, 1.0);
    let t = water.glint.w;
    var disp_m = vec3<f32>(0.0);
    var slope_xz = vec2<f32>(0.0);
    var unshoaled_dy_m = 0.0;
    if (amp_open_u * depth_env > 1.0e-4) {
        let amp_m = amp_open_u * depth_env;
        var acc = GerstnerWaveAcc(0.0, vec2<f32>(0.0), vec2<f32>(0.0), 1.0, 0.0);
        acc = add_gerstner_component(acc, pos_m, t, amp_m, steepness, l0, theta_base, 0.55);
        acc = add_gerstner_component(acc, pos_m, t, amp_m, steepness, l0 * 0.63, theta_base + 0.34, 0.30);
        acc = add_gerstner_component(acc, pos_m, t, amp_m, steepness, l0 * 0.41, theta_base - 0.42, 0.22);
        disp_m += vec3<f32>(acc.dxz_m.x, acc.dy_m, acc.dxz_m.y);
        slope_xz += acc.slope_num / max(acc.jac_h, 0.35);
        unshoaled_dy_m += amp_open_u * acc.unit_dy;
    }
    if (amp_shore_u * depth_env > 1.0e-4) {
        let amp_m = amp_shore_u * depth_env;
        let exp_s = exp(-max(sf.y, 0.0) / 7.0);
        let phi_d = sf.y + 4.55 * (1.0 - exp_s);
        let dphi_dd = 1.0 + 0.65 * exp_s;
        let eta = 1.10 * sin(0.085 * pos_m.x + 0.063 * pos_m.y) + 0.70 * sin(-0.113 * pos_m.x + 0.097 * pos_m.y);
        let shore_pos_m = onshore_dir * (-phi_d + 0.35 * eta) + vec2<f32>(-onshore_dir.y, onshore_dir.x) * (0.55 * eta);
        let theta_s = atan2(onshore_dir.y, onshore_dir.x);
        var s_acc = GerstnerWaveAcc(0.0, vec2<f32>(0.0), vec2<f32>(0.0), 1.0, 0.0);
        s_acc = add_gerstner_component(s_acc, shore_pos_m, t, amp_m, steepness, l0, theta_s, 0.55);
        s_acc = add_gerstner_component(s_acc, shore_pos_m, t, amp_m, steepness, l0 * 0.63, theta_s + 0.22, 0.30);
        s_acc = add_gerstner_component(s_acc, shore_pos_m, t, amp_m, steepness, l0 * 0.41, theta_s - 0.25, 0.22);
        disp_m += vec3<f32>(s_acc.dxz_m.x, s_acc.dy_m, s_acc.dxz_m.y);
        slope_xz += (s_acc.slope_num * dphi_dd) / max(s_acc.jac_h, 0.35);
        unshoaled_dy_m += amp_shore_u * s_acc.unit_dy;
    }
    return GerstnerSwell(disp_m, slope_xz, unshoaled_dy_m, true);
}

fn gust_at(world: vec3<f32>) -> f32 {
    if (water.gust.x <= 0.0) {
        return 1.0;
    }
    let p = world.xz * water.gust.y + water.gust.zw;
    let n = 0.65 * fog_value_noise(p) + 0.35 * fog_value_noise(p * 2.13 + vec2<f32>(17.0, 5.0));
    return max(1.0 + water.gust.x * (2.0 * n - 1.0), 0.0);
}

fn fetch_sample(cr: vec2<f32>) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(t_fetch));
    return textureSampleLevel(t_fetch, s_clamp_linear, (cr + vec2<f32>(0.5)) / dims, 0.0);
}

fn fetch_peak_from_r(r: f32) -> f32 {
    let developed = water.spectrum.x;
    if (water.fetch.x < 0.5 || water.fft.x < 0.5) {
        return developed;
    }
    let fetch = max(exp2(r * FETCH_LOG2_MAX) - 1.0, 0.05);
    let w_p = 22.0 * pow(WATER_G * WATER_G / (max(water.fetch.y, 0.1) * fetch), 1.0 / 3.0);
    return max(w_p * w_p / WATER_G, developed);
}

fn peak_weight(k: f32, k_p: f32) -> f32 {
    let g = water.spectrum.x;
    if (k_p <= g) {
        return 1.0;
    }
    return exp(-0.5 * (k_p * k_p - g * g) / max(k * k, 1.0e-6));
}
