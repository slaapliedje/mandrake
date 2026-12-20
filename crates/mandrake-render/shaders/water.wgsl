struct WaterUniforms {
    grid: vec4<f32>,
    wobble: vec4<f32>,
    phase: vec4<f32>,
    absorb: vec4<f32>,
    water_color: vec4<f32>,
    surface: vec4<f32>,
    light: vec4<f32>,
    light_color: vec4<f32>,
    falloff: vec4<f32>,
    extinction: vec4<f32>,
    backscatter: vec4<f32>,
    particle: vec4<f32>,
    refraction: vec4<f32>,
    ripple: vec4<f32>,
    wet: vec4<f32>,
    fft: vec4<f32>,
    cascades: array<vec4<f32>, 3>,
    gust: vec4<f32>,
    spectrum: vec4<f32>,
    fetch: vec4<f32>,
    glint: vec4<f32>,
    reflection: vec4<f32>,
    reflection_extra: vec4<f32>,
    selective_absorption: vec4<f32>,
    optics: vec4<f32>,
    flow_foam: vec4<f32>,
    swell_wave: vec4<f32>,
};

const WATER_G: f32 = 9.81;
const WATER_TAU: f32 = 6.28318530718;
const FETCH_LOG2_MAX: f32 = 8.0056245;

@group(3) @binding(0)
var<uniform> water: WaterUniforms;

@group(3) @binding(1)
var t_floor: texture_2d<f32>;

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

struct WaterVertexOutput {
    @invariant @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) affine: vec3<f32>,
    @location(2) world_pos: vec3<f32>,
    @location(3) level: vec2<f32>,
};

struct WaterDetailVertexOutput {
    @invariant @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) affine: vec3<f32>,
    @location(2) world_pos: vec3<f32>,
    @location(3) level: vec2<f32>,
    @location(4) coord0: vec2<f32>,
    @location(5) coord1: vec2<f32>,
    @location(6) coord2: vec2<f32>,
    @location(7) @interpolate(flat) layers: u32,
    @location(8) weights: vec3<f32>,
};

fn vertex_grid(uv: vec2<f32>) -> vec2<f32> {
    let dims = vec2<f32>(textureDimensions(t_floor)) - vec2<f32>(1.0);
    return round(uv * dims * 2.0) * 0.5;
}

fn grid_info(cr: vec2<f32>) -> vec4<f32> {
    let dims = vec2<i32>(textureDimensions(t_floor));
    let last = dims - vec2<i32>(1);
    let c = clamp(cr, vec2<f32>(0.0), vec2<f32>(last));
    let i = vec2<i32>(floor(c));
    let f = c - floor(c);
    let h00 = textureLoad(t_floor, clamp(i, vec2<i32>(0), last), 0);
    let h10 = textureLoad(t_floor, clamp(i + vec2<i32>(1, 0), vec2<i32>(0), last), 0);
    let h01 = textureLoad(t_floor, clamp(i + vec2<i32>(0, 1), vec2<i32>(0), last), 0);
    let h11 = textureLoad(t_floor, clamp(i + vec2<i32>(1, 1), vec2<i32>(0), last), 0);
    return mix(mix(h00, h10, f.x), mix(h01, h11, f.x), f.y);
}

fn cell_max_floor(cr: vec2<f32>) -> f32 {
    let dims = vec2<i32>(textureDimensions(t_floor));
    let last = dims - vec2<i32>(1);
    let c = clamp(cr, vec2<f32>(0.0), vec2<f32>(last));
    let i = vec2<i32>(floor(c));
    let h00 = textureLoad(t_floor, clamp(i, vec2<i32>(0), last), 0).x;
    let h10 = textureLoad(t_floor, clamp(i + vec2<i32>(1, 0), vec2<i32>(0), last), 0).x;
    let h01 = textureLoad(t_floor, clamp(i + vec2<i32>(0, 1), vec2<i32>(0), last), 0).x;
    let h11 = textureLoad(t_floor, clamp(i + vec2<i32>(1, 1), vec2<i32>(0), last), 0).x;
    return max(max(h00, h10), max(h01, h11));
}

fn water_vertex(position: vec3<f32>, uv: vec2<f32>, info: vec4<f32>) -> WaterVertexOutput {
    var out: WaterVertexOutput;
    out.clip_position = scene.view_proj * vec4<f32>(position, 1.0);
    out.uv = uv;
    out.world_pos = position;
    out.affine = vec3<f32>(uv * out.clip_position.w, out.clip_position.w);
    out.level = info.yz;
    return out;
}

@vertex
fn vs_bed(in: VertexInput) -> WaterVertexOutput {
    return water_vertex(in.position, in.uv, grid_info(vertex_grid(in.uv)));
}

@vertex
fn vs_bed_detail(in: DetailVertexInput) -> WaterDetailVertexOutput {
    let base = water_vertex(in.position, in.uv, grid_info(vertex_grid(in.uv)));
    var out: WaterDetailVertexOutput;
    out.clip_position = base.clip_position;
    out.uv = base.uv;
    out.affine = base.affine;
    out.world_pos = base.world_pos;
    out.level = base.level;
    out.coord0 = in.coord0;
    out.coord1 = in.coord1;
    out.coord2 = in.coord2;
    out.layers = in.layers;
    out.weights = in.weights.xyz;
    return out;
}

fn surface_grid(uv: vec2<f32>) -> vec2<f32> {
    let dims = vec2<f32>(textureDimensions(t_floor)) - vec2<f32>(1.0);
    return round(uv * dims * 24.0) / 24.0;
}

struct GerstnerSwell {
    disp_m: vec3<f32>,
    slope_xz: vec2<f32>,
};

struct GerstnerWaveAcc {
    dy_m: f32,
    dxz_m: vec2<f32>,
    slope_num: vec2<f32>,
    jac_h: f32,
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
    return acc;
}

fn eval_gerstner_swell(world_xz: vec2<f32>, depth_render: f32, fetch_r: f32) -> GerstnerSwell {
    if (water.swell_wave.x <= 1.0e-4 || water.fft.x < 0.5 || depth_render <= 0.0) {
        return GerstnerSwell(vec3<f32>(0.0), vec2<f32>(0.0));
    }
    let per_cell = max(water.fetch.z, 0.2);
    let depth_m = depth_render * per_cell;
    let pos_m = world_xz * per_cell;
    let fetch_m = select(
        120.0,
        max(exp2(fetch_r * FETCH_LOG2_MAX) - 1.0, 0.05),
        water.fetch.x >= 0.5,
    );
    let fetch_env = smoothstep(10.0, 58.0, fetch_m);
    let depth_env = smoothstep(0.04, 0.55, depth_m);
    let amp_m = water.swell_wave.x * fetch_env * depth_env;
    if (amp_m <= 1.0e-4) {
        return GerstnerSwell(vec3<f32>(0.0), vec2<f32>(0.0));
    }
    let l0 = max(water.swell_wave.y, 2.0);
    let steepness = clamp(water.swell_wave.z, 0.0, 1.0);
    let theta_base = water.swell_wave.w;
    let t = water.glint.w;
    var acc = GerstnerWaveAcc(0.0, vec2<f32>(0.0), vec2<f32>(0.0), 1.0);
    acc = add_gerstner_component(acc, pos_m, t, amp_m, steepness, l0, theta_base, 0.55);
    acc = add_gerstner_component(
        acc,
        pos_m,
        t,
        amp_m,
        steepness,
        l0 * 0.63,
        theta_base + 0.34,
        0.30,
    );
    acc = add_gerstner_component(
        acc,
        pos_m,
        t,
        amp_m,
        steepness,
        l0 * 0.41,
        theta_base - 0.42,
        0.22,
    );
    let slope_xz = acc.slope_num / max(acc.jac_h, 0.35);
    return GerstnerSwell(vec3<f32>(acc.dxz_m.x, acc.dy_m, acc.dxz_m.y), slope_xz);
}

@vertex
fn vs_surface(in: VertexInput) -> WaterVertexOutput {
    let cr = surface_grid(in.uv);
    let info = grid_info(cr);
    let cell = 1.0 / water.grid.z;
    var p = vec3<f32>(water.grid.x - cr.x * cell, info.y, cr.y * cell - water.grid.y);
    if (info.z > 0.999) {
        let floor_h = smooth_floor(cr);
        let depth = max(info.y - min_depth() - floor_h, 0.0);
        if (depth > 0.0) {
            let safe_clearance = max(info.y - max(max(info.x, floor_h), cell_max_floor(cr)), 0.0);
            let w_scale = wave_scale(depth);
            let shore_taper = smoothstep(0.0, 0.08, depth);
            let turns = (water.phase.x + cr.x * water.phase.y + cr.y * water.phase.z) / 65536.0;
            var dy = 0.0;
            var dxz = vec2<f32>(0.0);
            if (water.fft.x > 0.5) {
                var fetch_r = 1.0;
                if (water.fetch.x >= 0.5) {
                    fetch_r = fetch_sample(cr).x;
                }
                let k_p = fetch_peak_from_r(fetch_r);
                let local = gust_at(p);
                let ds = cell * max(water.fft.w, 0.25);
                var fft_h = 0.0;
                var fft_d = vec2<f32>(0.0);
                for (var c = 0; c < 3; c++) {
                    let cascade = water.cascades[c];
                    let pw = peak_weight(cascade.z, k_p);
                    if (pw > 0.02) {
                        let lod = clamp(log2(max(ds * cascade.x * 128.0, 1.0)), 0.0, 7.0);
                        let shoal = sqrt(tanh(cascade.y * max(depth, 1.0e-4)));
                        let keep = shoal * pw * local;
                        let uv = p.xz * cascade.x;
                        let wt = textureSampleLevel(t_waves, s_waves, uv, c, lod);
                        let ct = textureSampleLevel(t_waves, s_waves, uv, c + 3, lod);
                        fft_h += wt.w * keep;
                        fft_d += ct.xy * keep;
                    }
                }
                let inv_per_cell = 1.0 / max(water.fetch.z, 1.0e-4);
                dy += fft_h * inv_per_cell * shore_taper;
                let horiz_fade = shore_taper * smoothstep(0.0, 0.25, depth) * clamp(info.w, 0.0, 1.0);
                dxz += fft_d * (water.fft.z * inv_per_cell * horiz_fade);
                let swell = eval_gerstner_swell(p.xz, depth, fetch_r);
                let swell_vert_fade = smoothstep(0.35, 1.05, safe_clearance);
                let swell_horiz_fade = horiz_fade * smoothstep(0.30, 0.90, safe_clearance);
                dy += swell.disp_m.y * (inv_per_cell * swell_vert_fade);
                dxz += swell.disp_m.xz * (inv_per_cell * swell_horiz_fade);
                dy += water.wobble.x * sin(WATER_TAU * fract(turns)) * water.falloff.z * 0.2 * w_scale * shore_taper;
            } else {
                dy += water.wobble.x * sin(WATER_TAU * fract(turns)) * water.falloff.z * w_scale * shore_taper;
            }
            if (water.ripple.x > 0.5) {
                let r_dims = vec2<f32>(textureDimensions(t_ripple));
                let r_uv = (cr - water.ripple.yz) * water.ripple.w / r_dims;
                if (all(r_uv > vec2<f32>(0.0)) && all(r_uv < vec2<f32>(1.0))) {
                    dy += textureSampleLevel(t_ripple, s_clamp_linear, r_uv, 0.0).r * shore_taper;
                }
            }
            let max_drop = 0.65 * max(safe_clearance - 0.30, 0.0) + 0.12 * min(safe_clearance, 0.30);
            dy = max(dy, -max_drop);
            p = vec3<f32>(p.x + dxz.x, p.y + dy, p.z + dxz.y);
        }
    }
    return water_vertex(p, in.uv, info);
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

struct WaterLight {
    dir: vec3<f32>,
    color_srgb: vec3<f32>,
    specular: f32,
    sun_coupled: bool,
};

fn active_water_light() -> WaterLight {
    let explicit_override = water.optics.z > 0.5;
    let sun_active = sun_shadow.shadow_params.x > 0.0;
    if (sun_active && !explicit_override) {
        let sun_len = length(sun_shadow.sun_dir_intensity.xyz);
        let dir = select(
            water.light.xyz,
            sun_shadow.sun_dir_intensity.xyz / max(sun_len, 1.0e-5),
            sun_len > 1.0e-4,
        );
        let sun_gain = 0.65 + 0.55 * max(sun_shadow.sun_dir_intensity.w, 0.0);
        let color_srgb = sun_shadow.sun_color_shadow.rgb * water.light_color.rgb * sun_gain;
        return WaterLight(dir, color_srgb, water.optics.w, true);
    }
    return WaterLight(water.light.xyz, water.light_color.rgb, water.light.w, false);
}

fn water_sun_visibility(world_pos: vec3<f32>) -> f32 {
    if (sun_shadow.shadow_params.x <= 0.0) {
        return 1.0;
    }
    let sun_len = length(sun_shadow.sun_dir_intensity.xyz);
    let sun_dir = select(
        vec3<f32>(0.0, 1.0, 0.0),
        sun_shadow.sun_dir_intensity.xyz / max(sun_len, 1.0e-5),
        sun_len > 1.0e-4,
    );
    let raw_vis = sun_shadow_visibility(world_pos, vec3<f32>(0.0, 0.045, 0.0) + sun_dir * 0.08);
    return mix(1.0, raw_vis, clamp(sun_shadow.sun_color_shadow.w, 0.0, 1.0));
}

fn water_filmic(x_in: vec3<f32>) -> vec3<f32> {
    let x = max(x_in, vec3<f32>(0.0));
    let peak = max(x.r, max(x.g, x.b));
    let hue_preserved = x / (1.0 + peak * 0.35);
    let channel_rolled = x / (vec3<f32>(1.0) + x * 0.35);
    return mix(hue_preserved, channel_rolled, clamp((peak - 1.0) * 0.4, 0.0, 0.65));
}

const SHORE_BAND: f32 = 0.15;

fn surface_missing(in: WaterVertexOutput) -> bool {
    return in.level.y < 0.999;
}

fn min_depth() -> f32 {
    return water.reflection_extra.w;
}

fn smooth_floor(cr_in: vec2<f32>) -> f32 {
    let dims = vec2<f32>(textureDimensions(t_smooth_floor));
    let uv = (clamp(cr_in * 4.0, vec2<f32>(0.0), dims - vec2<f32>(1.0)) + vec2<f32>(0.5)) / dims;
    return textureSampleLevel(t_smooth_floor, s_clamp_linear, uv, 0.0).x;
}
