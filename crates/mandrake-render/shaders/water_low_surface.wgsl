@group(3) @binding(7) var t_fetch: texture_2d<f32>;
@group(3) @binding(11) var t_smooth_floor: texture_2d<f32>;
@group(3) @binding(12) var s_clamp_linear: sampler;

struct LowWaterLight {
    dir: vec3<f32>,
    color_srgb: vec3<f32>,
    specular: f32,
    sun_coupled: bool,
};

struct LowWaterSample {
    normal: vec4<f32>,
    cover: f32,
    still_pos: f32,
};

fn water_grid(world: vec3<f32>) -> vec2<f32> {
    return vec2<f32>((water.grid.x - world.x) * water.grid.z, (world.z + water.grid.y) * water.grid.z);
}

fn active_water_light() -> LowWaterLight {
    if (sun_shadow.shadow_params.x > 0.0 && water.optics.z <= 0.5) {
        let sun_len = length(sun_shadow.sun_dir_intensity.xyz);
        let dir = select(water.light.xyz, sun_shadow.sun_dir_intensity.xyz / max(sun_len, 1.0e-5), sun_len > 1.0e-4);
        let sun_gain = 0.65 + 0.55 * max(sun_shadow.sun_dir_intensity.w, 0.0);
        return LowWaterLight(dir, sun_shadow.sun_color_shadow.rgb * water.light_color.rgb * sun_gain, water.optics.w, true);
    }
    return LowWaterLight(water.light.xyz, water.light_color.rgb, water.light.w, false);
}

fn water_filmic(x_in: vec3<f32>) -> vec3<f32> {
    let x = max(x_in, vec3<f32>(0.0));
    let peak = max(x.r, max(x.g, x.b));
    return mix(x / (1.0 + peak * 0.35), x / (vec3<f32>(1.0) + x * 0.35), clamp((peak - 1.0) * 0.4, 0.0, 0.65));
}

fn water_out(linear: vec3<f32>) -> vec3<f32> {
    return select(scene_encode_srgb(linear), linear, water.surface.w < 0.5);
}

fn ggx_water_brdf_cos(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, normal_variance: f32) -> f32 {
    let n_dot_l_raw = dot(n, l);
    if (n_dot_l_raw <= 0.0) {
        return 0.0;
    }
    let alpha = clamp(sqrt(1.0 / (max(water.light_color.w, 1.0) + 2.0) + 0.65 * max(normal_variance, 0.0)), 0.025, 0.65);
    let n_dot_v = max(dot(n, v), 1.0e-4);
    let n_dot_l = max(n_dot_l_raw, 1.0e-4);
    let h = normalize(l + v);
    let n_dot_h = clamp(dot(n, h), 0.0, 1.0);
    let a2 = alpha * alpha;
    let denom = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    let d_ggx = a2 / (3.14159265 * max(denom * denom, 1.0e-7));
    let gv = n_dot_l * sqrt(a2 + (1.0 - a2) * n_dot_v * n_dot_v);
    let gl = n_dot_v * sqrt(a2 + (1.0 - a2) * n_dot_l * n_dot_l);
    return d_ggx * (0.5 / max(gv + gl, 1.0e-5)) * (0.02 + 0.98 * pow(1.0 - clamp(dot(v, h), 0.0, 1.0), 5.0)) * n_dot_l;
}

fn low_sky_reflection(r: vec3<f32>, wlight: LowWaterLight, fog: f32) -> vec3<f32> {
    let ry = clamp(select(abs(r.y) * 0.12, r.y, r.y >= 0.0), 0.0, 1.0);
    let up = pow(ry, 0.55);
    let ambient = mix(vec3<f32>(1.0), scene.ambient_tint.rgb, clamp(scene.ambient_tint.a, 0.0, 1.0));
    let has_sun = wlight.specular > 0.0 || wlight.sun_coupled;
    let warm_low_sun = select(0.0, pow(1.0 - clamp(wlight.dir.y, 0.0, 1.0), 2.2), has_sun);
    let sun_tint = clamp(wlight.color_srgb, vec3<f32>(0.0), vec3<f32>(1.6));
    let horizon_warmth = select(0.32, 0.56, wlight.sun_coupled) + 0.18 * warm_low_sun;
    let horizon = vec3<f32>(0.72, 0.79, 0.85) * mix(vec3<f32>(1.0), sun_tint, clamp(horizon_warmth, 0.0, 0.85));
    var sky_srgb = mix(mix(vec3<f32>(0.42, 0.56, 0.73), vec3<f32>(0.17, 0.30, 0.50), up), horizon, exp(-ry * 7.0));
    if (has_sun) {
        let az_denom = length(r.xz) * length(wlight.dir.xz);
        let az_cos = select(0.0, max(dot(r.xz, wlight.dir.xz) / max(az_denom, 1.0e-4), 0.0), az_denom > 1.0e-4);
        let mie = pow(az_cos, 3.0) * exp(-ry * 4.5) * (0.16 + 0.22 * warm_low_sun)
            + pow(max(dot(r, wlight.dir), 0.0), 8.0) * (1.0 - 0.45 * up) * 0.24;
        sky_srgb += sun_tint * vec3<f32>(1.06, 0.94, 0.80) * mie;
    }
    sky_srgb *= ambient;
    if (scene.fog.a != 0.0 || scene.fog_height.x != 0.0) {
        sky_srgb = mix(scene.fog.rgb, sky_srgb, fog);
    }
    return srgb_to_linear(max(sky_srgb, vec3<f32>(0.0)));
}

fn low_water_sample(world: vec3<f32>, level_x: f32, cr: vec2<f32>, footprint: f32) -> LowWaterSample {
    let sf_dims = vec2<f32>(textureDimensions(t_smooth_floor));
    let sf = textureSampleLevel(t_smooth_floor, s_clamp_linear, (clamp(cr * 4.0, vec2<f32>(0.0), sf_dims - vec2<f32>(1.0)) + vec2<f32>(0.5)) / sf_dims, 0.0);
    let fetch_tex = textureSampleLevel(t_fetch, s_clamp_linear, (cr + vec2<f32>(0.5)) / vec2<f32>(textureDimensions(t_fetch)), 0.0);
    let still_pos = max(level_x - water.reflection_extra.w - sf.x, 0.0);
    let cover = smoothstep(1.0, 2.5, fetch_tex.y * 16.0 - 8.0);
    if (still_pos <= 0.0) {
        return LowWaterSample(vec4<f32>(0.0, 1.0, 0.0, 0.0), cover, 0.0);
    }
    let raw_flow = clamp((fetch_tex.zw * 255.0 - vec2<f32>(128.0)) / 127.0, vec2<f32>(-1.0), vec2<f32>(1.0));
    let flow_dir = select(raw_flow, vec2<f32>(0.0), dot(raw_flow, raw_flow) < 1.0e-4);
    let shore_cfg = clamp(water.flow_foam.w, 0.0, 1.0);
    let turns = (water.phase.x + cr.x * water.phase.y + cr.y * water.phase.z) / 65536.0;
    let w_scale = select(clamp(still_pos / water.grid.w, 0.0, 1.0), 1.0, water.grid.w <= 0.0);
    let wk = water.wobble.x * cos(WATER_TAU * fract(turns)) * (WATER_TAU / 65536.0)
        * water.wobble.y * w_scale * water.falloff.z * (1.0 - 0.55 * shore_cfg) / (1.0 + 2.5 * footprint * water.grid.z);
    var slope_xz = vec2<f32>(-wk * water.phase.y, wk * water.phase.z) * water.grid.z;
    var normal_var = 0.0;
    let per_cell = max(water.fetch.z, 0.2);
    let depth_m = still_pos * per_cell;
    let fp_m = footprint * per_cell;
    let pos_m = world.xz * per_cell;
    let t = water.glint.w;
    let wind_blend = clamp(water.falloff.w, 0.0, 1.0);
    let wind_dir = vec2<f32>(cos(water.swell_wave.w), sin(water.swell_wave.w));
    let shore_mag = length(sf.zw);
    if (shore_cfg > 1.0e-4 && shore_mag > 1.0e-4) {
        let onshore_dir = sf.zw / shore_mag;
        let tang_dir = vec2<f32>(-onshore_dir.y, onshore_dir.x);
        let shore_gate = shore_cfg * shore_mag * mix(1.0, 0.55 + 0.45 * clamp(0.5 + 0.5 * dot(wind_dir, onshore_dir), 0.0, 1.0), wind_blend);
        let exp_s = exp(-max(sf.y, 0.0) / 7.0);
        let phi_d = sf.y + 4.55 * (1.0 - exp_s);
        let dphi_dd = 1.0 + 0.65 * exp_s;
        let taper = smoothstep(0.01, 0.12, depth_m);
        let k1 = WATER_TAU / 3.1;
        let aa1 = 1.0 / (1.0 + 2.6 * (fp_m * k1 * dphi_dd) * (fp_m * k1 * dphi_dd));
        let sa1 = k1 * 0.024 * shore_gate * sqrt(tanh(k1 * max(depth_m, 1.0e-3))) * taper * dphi_dd;
        let phi1 = -k1 * (phi_d - 0.35 * (0.65 * sin(0.21 * pos_m.x + 0.16 * pos_m.y) + 0.42 * sin(-0.27 * pos_m.x + 0.23 * pos_m.y))) - fract(t * (sqrt(WATER_G * k1) / WATER_TAU)) * WATER_TAU;
        let s1 = sin(phi1);
        let c1 = cos(phi1);
        slope_xz += (onshore_dir + tang_dir * (0.09 * cos(0.24 * pos_m.x - 0.19 * pos_m.y))) * (sa1 * aa1 * (c1 + 0.72 * s1 * c1 + 0.16 * (c1 * c1 - s1 * s1)));
        normal_var += (1.0 - aa1) * sa1 * sa1;
        let k2 = WATER_TAU / 1.75;
        let aa2 = 1.0 / (1.0 + 2.6 * (fp_m * k2 * dphi_dd) * (fp_m * k2 * dphi_dd));
        let sa2 = k2 * 0.0095 * shore_gate * sqrt(tanh(k2 * max(depth_m, 1.0e-3))) * taper * dphi_dd;
        let phi2 = -k2 * (phi_d - 0.26 * (0.48 * sin(0.39 * pos_m.x - 0.31 * pos_m.y) + 0.32 * sin(-0.44 * pos_m.x - 0.29 * pos_m.y))) - fract(t * (sqrt(WATER_G * k2) / WATER_TAU)) * WATER_TAU;
        let s2 = sin(phi2);
        let c2 = cos(phi2);
        slope_xz += (onshore_dir - tang_dir * (0.11 * sin(0.33 * pos_m.x + 0.27 * pos_m.y))) * (sa2 * aa2 * (c2 + 0.56 * s2 * c2 + 0.12 * (c2 * c2 - s2 * s2)));
        normal_var += (1.0 - aa2) * sa2 * sa2;
    }
    let flow_sq = dot(flow_dir, flow_dir);
    let flow_len = sqrt(flow_sq);
    if (water.flow_foam.y > 0.0 && flow_sq > 0.0025) {
        let f_dir = flow_dir / flow_len;
        let f_perp = vec2<f32>(-f_dir.y, f_dir.x);
        let fg = clamp(flow_len, 0.0, 1.0) * smoothstep(0.02, 0.25, depth_m);
        let ua = dot(f_dir, pos_m);
        let uc = dot(f_perp, pos_m);
        let kf1 = WATER_TAU / 2.3;
        let aaf1 = 1.0 / (1.0 + 2.6 * (fp_m * kf1) * (fp_m * kf1));
        let pf1 = kf1 * (ua + 0.28 * (0.75 * sin(0.42 * uc + 0.17 * ua) + 0.45 * sin(-0.67 * uc + 0.23 * ua))) - fract(t * ((sqrt(WATER_G * kf1) + kf1 * water.flow_foam.y) / WATER_TAU)) * WATER_TAU;
        let af1 = 0.036 * fg;
        slope_xz += (f_dir + f_perp * (0.14 * cos(0.42 * uc))) * (af1 * aaf1 * cos(pf1));
        normal_var += (1.0 - aaf1) * af1 * af1;
        let kf2 = WATER_TAU / 1.35;
        let aaf2 = 1.0 / (1.0 + 2.6 * (fp_m * kf2) * (fp_m * kf2));
        let pf2 = kf2 * (ua + 0.22 * (0.55 * sin(0.78 * uc - 0.29 * ua) + 0.35 * sin(-1.05 * uc + 0.37 * ua))) - fract(t * ((sqrt(WATER_G * kf2) + kf2 * water.flow_foam.y) / WATER_TAU)) * WATER_TAU;
        let af2 = 0.025 * fg;
        slope_xz += (f_dir - f_perp * (0.14 * sin(0.78 * uc))) * (af2 * aaf2 * cos(pf2));
        normal_var += (1.0 - aaf2) * af2 * af2;
    }
    let open_gate = (1.0 - 0.55 * clamp(shore_mag * shore_cfg, 0.0, 1.0)) * (1.0 - 0.45 * clamp(flow_len, 0.0, 1.0)) * smoothstep(0.015, 0.18, depth_m);
    if (open_gate > 1.0e-4) {
        let wls = vec3<f32>(4.7, 2.6, 1.45);
        let angs = vec3<f32>(0.62, 3.0199632, 5.4199265);
        let amps = vec3<f32>(0.032, 0.026, 0.021);
        for (var i = 0; i < 3; i++) {
            let k = WATER_TAU / wls[i];
            let d = vec2<f32>(cos(angs[i]), sin(angs[i]));
            let p_perp = vec2<f32>(-d.y, d.x);
            let aa = 1.0 / (1.0 + 2.6 * (fp_m * k) * (fp_m * k));
            let s_amp = amps[i] * open_gate * mix(1.0, 0.65 + 0.65 * clamp(0.5 + 0.5 * dot(d, wind_dir), 0.0, 1.0), wind_blend) * sqrt(tanh(k * max(depth_m, 1.0e-3)));
            let along = dot(d, pos_m);
            let across = dot(p_perp, pos_m);
            let phi = k * (along + 0.32 * sin(0.27 * across + 0.11 * along + f32(i) * 1.7)) - fract(t * (sqrt(WATER_G * k) / WATER_TAU)) * WATER_TAU;
            slope_xz += (d + p_perp * (0.08 * cos(0.27 * across + f32(i) * 1.7))) * (s_amp * aa * (cos(phi) + 0.34 * sin(phi) * cos(phi)));
            normal_var += (1.0 - aa) * s_amp * s_amp;
        }
        normal_var += 0.0012 * open_gate * open_gate;
    }
    return LowWaterSample(vec4<f32>(normalize(vec3<f32>(-slope_xz.x, 1.0, -slope_xz.y)), normal_var), cover, still_pos);
}

@fragment
fn fs_low_keep(in: WaterVertexOutput) -> @location(0) vec4<f32> {
    let footprint = max(length(dpdx(in.world_pos)), length(dpdy(in.world_pos)));
    if (surface_missing(in)) { discard; }
    let sample = low_water_sample(in.world_pos, in.level.x, water_grid(in.world_pos), footprint);
    let v = normalize(scene.camera_pos.xyz - in.world_pos);
    let rts_keep = mix(0.45, 0.95, pow(1.0 - clamp(dot(sample.normal.xyz, v), 0.0, 1.0), 2.2))
        * clamp(water.reflection.y, 0.0, 1.5) * smoothstep(0.0, max(water.wobble.z, 1.0e-4), sample.still_pos) * sample.cover;
    return vec4<f32>(clamp(rts_keep, 0.0, 1.0));
}

@fragment
fn fs_low_surface(in: WaterVertexOutput) -> @location(0) vec4<f32> {
    let footprint = max(length(dpdx(in.world_pos)), length(dpdy(in.world_pos)));
    if (surface_missing(in)) { discard; }
    let sample = low_water_sample(in.world_pos, in.level.x, water_grid(in.world_pos), footprint);
    let v = normalize(scene.camera_pos.xyz - in.world_pos);
    let fresnel = mix(0.02 + 0.98 * pow(1.0 - clamp(dot(sample.normal.xyz, v), 0.0, 1.0), 5.0), 0.11, clamp(sample.normal.w * 1.6, 0.0, 0.35));
    let fog = select(1.0, height_fog_factor(in.clip_position, in.world_pos), scene.fog.a != 0.0 || scene.fog_height.x != 0.0);
    let wlight = active_water_light();
    let sky_lin = low_sky_reflection(reflect(-v, sample.normal.xyz), wlight, fog);
    let shore = smoothstep(0.0, max(water.wobble.w, 1.0e-4), sample.still_pos);
    let sky_keep = clamp(fresnel * water.reflection.y, 0.0, 1.0) * shore;
    var sheen_lin = vec3<f32>(0.0);
    if (wlight.specular > 0.0) {
        let brdf = ggx_water_brdf_cos(sample.normal.xyz, v, wlight.dir, sample.normal.w);
        if (brdf > 0.0) {
            let night_scale = select(mix(vec3<f32>(1.0), scene.ambient_tint.rgb * 1.35, clamp(scene.ambient_tint.a, 0.0, 1.0)), vec3<f32>(1.0), wlight.sun_coupled || water.optics.z > 0.5);
            sheen_lin = water_filmic(srgb_to_linear(max(wlight.color_srgb * night_scale, vec3<f32>(0.0))) * (wlight.specular * 5.2 * brdf * shore * fog));
        }
    }
    return vec4<f32>((water_out(water_filmic(sky_lin)) * sky_keep + water_out(sheen_lin)) * sample.cover, sky_keep * sample.cover);
}
