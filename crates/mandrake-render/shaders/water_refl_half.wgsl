@group(3) @binding(14)
var t_ssr_half: texture_2d<f32>;

@group(3) @binding(15)
var t_floor_fast: texture_2d<f32>;

fn refl_half_normal(world: vec3<f32>, cr: vec2<f32>, depth: f32, footprint: f32) -> vec4<f32> {
    let ripple = ripple_slope(cr);
    var dh_dcol = 0.0;
    var dh_drow = 0.0;
    var wind = vec3<f32>(0.0);
    var swell_slope = vec2<f32>(0.0);
    if (water.fft.x > 0.5) {
        var fetch_r = 1.0;
        var flow_dir = vec2<f32>(0.0);
        if (water.fetch.x >= 0.5 || water.flow_foam.y > 0.0) {
            let fetch_tex = fetch_sample(cr);
            fetch_r = select(1.0, fetch_tex.x, water.fetch.x >= 0.5);
            flow_dir = select(vec2<f32>(0.0), decode_flow_dir(fetch_tex.zw), water.flow_foam.y > 0.0);
        }
        let k_p = fetch_peak_from_r(fetch_r);
        let fft = fft_slope(world, depth, footprint, k_p, fetch_r, flow_dir);
        let local = gust_at(world);
        let wavelets = shore_and_flow_wavelet_slope(world, cr, flow_dir, depth, footprint, local);
        wind = vec3<f32>(fft.normal_xy * local + wavelets.xy * 0.65, fft.lost * local * local);
        swell_slope = eval_gerstner_swell(world.xz, depth, fetch_r).slope_xz * 0.20;
    } else {
        let turns = (water.phase.x + cr.x * water.phase.y + cr.y * water.phase.z) / 65536.0;
        let wave = cos(WATER_TAU * fract(turns));
        let mip_fade = 1.0 / (1.0 + 2.5 * footprint * water.grid.z);
        let k = water.wobble.x * wave * WATER_TAU / 65536.0 * water.wobble.y
            * wave_scale(depth) * water.falloff.z * mip_fade;
        dh_dcol = k * water.phase.y;
        dh_drow = k * water.phase.z;
    }
    let dh_dx = -(dh_dcol + ripple.x) * water.grid.z + wind.x + swell_slope.x;
    let dh_dz = (dh_drow + ripple.y) * water.grid.z + wind.y + swell_slope.y;
    return vec4<f32>(normalize(vec3<f32>(-dh_dx, 1.0, -dh_dz)), wind.z);
}

fn ssr_sample_valid(uv: vec2<f32>, half_dims: vec2<i32>) -> vec4<f32> {
    let dims_f = vec2<f32>(half_dims);
    let last = max(half_dims - vec2<i32>(1), vec2<i32>(0));
    let tc = uv * dims_f - vec2<f32>(0.5);
    let base = vec2<i32>(floor(tc));
    let f = tc - floor(tc);

    let p00 = clamp(base, vec2<i32>(0), last);
    let p10 = clamp(base + vec2<i32>(1, 0), vec2<i32>(0), last);
    let p01 = clamp(base + vec2<i32>(0, 1), vec2<i32>(0), last);
    let p11 = clamp(base + vec2<i32>(1, 1), vec2<i32>(0), last);

    let s00 = textureLoad(t_ssr_half, p00, 0);
    let s10 = textureLoad(t_ssr_half, p10, 0);
    let s01 = textureLoad(t_ssr_half, p01, 0);
    let s11 = textureLoad(t_ssr_half, p11, 0);

    let w00 = select(0.0, (1.0 - f.x) * (1.0 - f.y), s00.a > 0.0);
    let w10 = select(0.0, f.x * (1.0 - f.y), s10.a > 0.0);
    let w01 = select(0.0, (1.0 - f.x) * f.y, s01.a > 0.0);
    let w11 = select(0.0, f.x * f.y, s11.a > 0.0);
    let w_sum = w00 + w10 + w01 + w11;
    if (w_sum <= 1.0e-4) {
        return vec4<f32>(0.0);
    }
    let rgb = (s00.rgb * w00 + s10.rgb * w10 + s01.rgb * w01 + s11.rgb * w11) / w_sum;
    return vec4<f32>(rgb, clamp(w_sum, 0.0, 1.0));
}

fn trace_ssr(
    world_pos: vec3<f32>,
    r: vec3<f32>,
    normal_var: f32,
    frag_xy: vec2<f32>,
) -> vec4<f32> {
    let half_dims = vec2<i32>(textureDimensions(t_ssr_half));
    if (half_dims.x <= 1 && half_dims.y <= 1) {
        return vec4<f32>(0.0);
    }
    let cell = 1.0 / max(water.grid.z, 1.0e-4);
    let max_dist = 42.0 * cell;
    let clip0 = scene.view_proj * vec4<f32>(world_pos, 1.0);
    if (clip0.w <= 0.1) {
        return vec4<f32>(0.0);
    }
    var clip1 = scene.view_proj * vec4<f32>(world_pos + r * max_dist, 1.0);
    if (clip1.w < 0.2) {
        let tc = clamp((clip0.w - 0.2) / max(clip0.w - clip1.w, 1.0e-4), 0.0, 1.0);
        clip1 = mix(clip0, clip1, tc);
    }
    let ndc0 = clip0.xyz / clip0.w;
    let ndc1 = clip1.xyz / max(clip1.w, 1.0e-4);
    let uv0 = vec2<f32>(ndc0.x * 0.5 + 0.5, 0.5 - ndc0.y * 0.5);
    let uv1_raw = vec2<f32>(ndc1.x * 0.5 + 0.5, 0.5 - ndc1.y * 0.5);
    let duv = uv1_raw - uv0;

    var t_box = 1.0;
    if (duv.x > 1.0e-5) {
        t_box = min(t_box, (0.998 - uv0.x) / duv.x);
    } else if (duv.x < -1.0e-5) {
        t_box = min(t_box, (0.002 - uv0.x) / duv.x);
    }
    if (duv.y > 1.0e-5) {
        t_box = min(t_box, (0.998 - uv0.y) / duv.y);
    } else if (duv.y < -1.0e-5) {
        t_box = min(t_box, (0.002 - uv0.y) / duv.y);
    }
    t_box = clamp(t_box, 0.0, 1.0);

    let uv_end = uv0 + duv * t_box;
    let z_end = mix(ndc0.z, ndc1.z, t_box);
    let inv_z0 = max(1.0 - ndc0.z, 1.0e-6);
    let inv_z_end = max(1.0 - z_end, 1.0e-6);
    let dims_f = vec2<f32>(half_dims);
    let len_px = length((uv_end - uv0) * dims_f);
    if (len_px < 1.25) {
        return vec4<f32>(0.0);
    }

    let s_min = min(1.25 / len_px, 0.08);
    let p_frag = floor(frag_xy);
    let jitter = fract(52.9829189 * fract(dot(p_frag, vec2<f32>(0.06711056, 0.00583715))));
    let last = half_dims - vec2<i32>(1);
    let max_thick_base = 14.0 * cell;

    var hit = false;
    var s_prev = s_min;
    var s_hit = 1.0;
    for (var i = 0; i < 12; i++) {
        if (!hit) {
            let u_step = (f32(i) + 0.2 + 0.8 * jitter) / 12.0;
            let s = mix(s_min, 1.0, pow(u_step, 1.5));
            let uv = mix(uv0, uv_end, s);
            let ray_inv_z = mix(inv_z0, inv_z_end, s);
            let hpx = clamp(vec2<i32>(floor(uv * dims_f)), vec2<i32>(0), last);
            let scene_inv_z = textureLoad(t_ssr_half, hpx, 0).a;
            if (scene_inv_z > 0.0 && ray_inv_z <= scene_inv_z * 0.9985) {
                let z_scene = 0.5 / max(scene_inv_z, 1.0e-5);
                let z_ray = 0.5 / max(ray_inv_z, 1.0e-5);
                if (z_ray - z_scene <= max(max_thick_base, 0.45 * z_scene)) {
                    hit = true;
                    s_hit = s;
                } else {
                    s_prev = s;
                }
            } else {
                s_prev = s;
            }
        }
    }
    if (!hit) {
        return vec4<f32>(0.0);
    }

    var lo = s_prev;
    var hi = s_hit;
    for (var b = 0; b < 3; b++) {
        let mid = 0.5 * (lo + hi);
        let uv_m = mix(uv0, uv_end, mid);
        let inv_zm = mix(inv_z0, inv_z_end, mid);
        let hpx_m = clamp(vec2<i32>(floor(uv_m * dims_f)), vec2<i32>(0), last);
        let sz_m = textureLoad(t_ssr_half, hpx_m, 0).a;
        if (sz_m > 0.0) {
            let zs = 0.5 / max(sz_m, 1.0e-5);
            let zr = 0.5 / max(inv_zm, 1.0e-5);
            if (inv_zm <= sz_m * 0.999 && zr - zs <= max(max_thick_base, 0.48 * zs)) {
                hi = mid;
            } else {
                lo = mid;
            }
        } else {
            lo = mid;
        }
    }
    let s_final = hi;
    let uv_hit = mix(uv0, uv_end, s_final);

    var sample = ssr_sample_valid(uv_hit, half_dims);
    if (sample.a <= 0.001) {
        return vec4<f32>(0.0);
    }
    let blur_r = water.reflection.w * sqrt(max(normal_var, 0.0));
    if (blur_r * dims_f.y > 0.75) {
        let dir_2d = uv_end - uv0;
        let dir_len = length(dir_2d);
        let perp = select(
            vec2<f32>(1.0, 0.0),
            vec2<f32>(-dir_2d.y, dir_2d.x) / max(dir_len, 1.0e-5),
            dir_len > 1.0e-4,
        );
        let off = vec2<f32>(perp.x * blur_r * dims_f.y / max(dims_f.x, 1.0), perp.y * blur_r);
        let s_l = ssr_sample_valid(
            clamp(uv_hit + off, vec2<f32>(0.001), vec2<f32>(0.999)),
            half_dims,
        );
        let s_r = ssr_sample_valid(
            clamp(uv_hit - off, vec2<f32>(0.001), vec2<f32>(0.999)),
            half_dims,
        );
        let w_tot = sample.a + 0.65 * (s_l.a + s_r.a);
        sample = vec4<f32>(
            (sample.rgb * sample.a + 0.65 * (s_l.rgb * s_l.a + s_r.rgb * s_r.a))
                / max(w_tot, 1.0e-5),
            sample.a,
        );
    }
    let edge_x = smoothstep(0.0, 0.05, uv_hit.x) * smoothstep(1.0, 0.95, uv_hit.x);
    let edge_y = smoothstep(0.0, 0.07, uv_hit.y) * smoothstep(1.0, 0.95, uv_hit.y);
    let ray_fade = 1.0 - smoothstep(0.88, 1.0, s_final);
    return vec4<f32>(sample.rgb, sample.a * edge_x * edge_y * ray_fade);
}

fn floor_fast_sample(cr_pt: vec2<f32>, fast_dims: vec2<f32>) -> vec4<f32> {
    let uv = (clamp(cr_pt, vec2<f32>(0.0), fast_dims - vec2<f32>(1.0)) + vec2<f32>(0.5)) / fast_dims;
    return textureSampleLevel(t_floor_fast, s_clamp_linear, uv, 0.0);
}

fn trace_heightfield_reflection_fast(
    world_pos: vec3<f32>,
    r: vec3<f32>,
    frag_xy: vec2<f32>,
    t_min: f32,
    t_max: f32,
    fast_dims: vec2<f32>,
) -> vec4<f32> {
    if (r.y > 0.88 || t_max <= t_min) {
        return vec4<f32>(0.0);
    }
    let cell = 1.0 / max(water.grid.z, 1.0e-4);
    let map_cells = fast_dims - vec2<f32>(1.0);
    if (map_cells.x <= 1.0 || map_cells.y <= 1.0) {
        return vec4<f32>(0.0);
    }
    let p_frag = floor(frag_xy);
    let jitter = fract(52.9829189 * fract(dot(p_frag + vec2<f32>(17.0, 31.0), vec2<f32>(0.06711056, 0.00583715))));
    var prev_t = t_min;
    var hit = false;
    var hi_t = t_max;
    for (var step = 0; step < 8; step++) {
        if (!hit) {
            let u_step = (f32(step) + 0.2 + 0.8 * jitter) / 8.0;
            let t = mix(t_min, t_max, pow(u_step, 1.45));
            let p = world_pos + r * t;
            let cr = water_grid(p);
            if (all(cr >= vec2<f32>(0.5)) && all(cr <= map_cells - vec2<f32>(0.5))) {
                let ff = floor_fast_sample(cr, fast_dims);
                if (p.y <= ff.r && ff.r > ff.g + 0.015) {
                    hi_t = t;
                    hit = true;
                } else {
                    prev_t = t;
                }
            }
        }
    }
    if (!hit) {
        return vec4<f32>(0.0);
    }
    var lo_t = prev_t;
    for (var b = 0; b < 3; b++) {
        let mid_t = 0.5 * (lo_t + hi_t);
        let p_m = world_pos + r * mid_t;
        let cr_m = clamp(water_grid(p_m), vec2<f32>(0.5), map_cells - vec2<f32>(0.5));
        let ff_m = floor_fast_sample(cr_m, fast_dims);
        if (p_m.y <= ff_m.r && ff_m.r > ff_m.g + 0.01) {
            hi_t = mid_t;
        } else {
            lo_t = mid_t;
        }
    }
    let p_lo = world_pos + r * lo_t;
    let p_hi = world_pos + r * hi_t;
    let c_lo = max(
        p_lo.y - floor_fast_sample(clamp(water_grid(p_lo), vec2<f32>(0.5), map_cells - vec2<f32>(0.5)), fast_dims).r,
        0.0,
    );
    let c_hi = p_hi.y - floor_fast_sample(clamp(water_grid(p_hi), vec2<f32>(0.5), map_cells - vec2<f32>(0.5)), fast_dims).r;
    let hit_t = mix(lo_t, hi_t, clamp(c_lo / max(c_lo - c_hi, 1.0e-4), 0.0, 1.0));
    let p_hit = world_pos + r * hit_t;
    let cr_hit = clamp(water_grid(p_hit), vec2<f32>(0.5), map_cells - vec2<f32>(0.5));
    let ff_hit = floor_fast_sample(cr_hit, fast_dims);
    if (ff_hit.r <= ff_hit.g + 0.01) {
        return vec4<f32>(0.0);
    }
    let uv_hit = cr_hit / map_cells;
    var terr_srgb = textureSampleLevel(t_diffuse, s_diffuse, uv_hit, 0.0).rgb;
    let amb_blend = clamp(scene.ambient_tint.a, 0.0, 1.0);
    if (amb_blend > 0.0) {
        terr_srgb *= mix(vec3<f32>(1.0), scene.ambient_tint.rgb, amb_blend);
    }
    if (sun_shadow.shadow_params.x > 0.0) {
        let hx = floor_fast_sample(cr_hit + vec2<f32>(1.0, 0.0), fast_dims).r
            - floor_fast_sample(cr_hit - vec2<f32>(1.0, 0.0), fast_dims).r;
        let hz = floor_fast_sample(cr_hit + vec2<f32>(0.0, 1.0), fast_dims).r
            - floor_fast_sample(cr_hit - vec2<f32>(0.0, 1.0), fast_dims).r;
        let n_terr = normalize(
            vec3<f32>(hx * 0.5 * water.grid.z, 1.0, -hz * 0.5 * water.grid.z),
        );
        let s_len = length(sun_shadow.sun_dir_intensity.xyz);
        let s_dir = select(
            vec3<f32>(0.0, 1.0, 0.0),
            sun_shadow.sun_dir_intensity.xyz / max(s_len, 1.0e-5),
            s_len > 1.0e-4,
        );
        let ndotl = clamp(0.35 + 0.65 * max(dot(n_terr, s_dir), 0.0), 0.0, 1.0);
        let sun_boost = sun_shadow.sun_color_shadow.rgb
            * (sun_shadow.sun_dir_intensity.w * 0.28 * ndotl);
        terr_srgb = terr_srgb * (vec3<f32>(1.0) + sun_boost)
            / (vec3<f32>(1.0) + terr_srgb * sun_boost * 0.35);
    }
    if (scene.fog.a != 0.0 || scene.fog_height.x != 0.0) {
        let clip_hit = scene.view_proj * vec4<f32>(p_hit, 1.0);
        let inv_w = 1.0 / max(clip_hit.w, 1.0e-4);
        let frag_hit = vec4<f32>(0.0, 0.0, clip_hit.z * inv_w, inv_w);
        let fog_f = height_fog_factor(frag_hit, p_hit);
        terr_srgb = mix(scene.fog.rgb, terr_srgb, fog_f);
    }
    let dist_fade = 1.0 - smoothstep(26.0 * cell, 42.0 * cell, hit_t);
    return vec4<f32>(
        srgb_to_linear(clamp(terr_srgb, vec3<f32>(0.0), vec3<f32>(1.0))),
        dist_fade,
    );
}

@fragment
fn fs_surface_refl_half(in: WaterVertexOutput) -> @location(0) vec4<f32> {
    let footprint = water_footprint(in.world_pos);
    if (surface_missing(in)) {
        discard;
    }
    if (water.reflection.x <= 0.0) {
        return vec4<f32>(0.0);
    }
    let cr = water_grid(in.world_pos);
    let floor_h = smooth_floor(cr);
    let still = in.level.x - min_depth() - floor_h;
    if (still <= -SHORE_BAND) {
        return vec4<f32>(0.0);
    }
    let normal = refl_half_normal(in.world_pos, cr, max(still, 0.0), footprint);
    let v = normalize(scene.camera_pos.xyz - in.world_pos);
    let dist_scale = clamp(water.reflection.z * water.grid.z, 0.0, 2.5);
    let n_refl = normalize(
        vec3<f32>(normal.x * dist_scale, max(normal.y, 0.15), normal.z * dist_scale),
    );
    let r_raw = reflect(-v, n_refl);
    let r_dir = normalize(vec3<f32>(r_raw.x, max(r_raw.y, 0.01), r_raw.z));
    let ssr_hit = trace_ssr(in.world_pos, r_dir, normal.w, in.clip_position.xy);
    var hf_hit = vec4<f32>(0.0);
    if (ssr_hit.a < 0.98) {
        let fast_dims = vec2<f32>(textureDimensions(t_floor_fast));
        let local_max_dry = floor_fast_sample(cr, fast_dims).b;
        let cell = 1.0 / max(water.grid.z, 1.0e-4);
        let t_min = 0.75 * cell;
        var t_max = 42.0 * cell;
        var skip_hf = false;
        if (r_dir.y > 0.0) {
            let base_y = min(in.world_pos.y, in.level.x);
            if (base_y >= local_max_dry) {
                skip_hf = true;
            } else {
                t_max = min(
                    t_max,
                    (local_max_dry - base_y) / max(r_dir.y, 1.0e-4) + 1.5 * cell,
                );
                if (t_max <= t_min) {
                    skip_hf = true;
                }
            }
        }
        if (!skip_hf) {
            hf_hit = trace_heightfield_reflection_fast(
                in.world_pos,
                r_dir,
                in.clip_position.xy,
                t_min,
                t_max,
                fast_dims,
            );
        }
    }
    let raw_a = clamp(ssr_hit.a + (1.0 - ssr_hit.a) * hf_hit.a, 0.0, 1.0);
    if (raw_a <= 0.001) {
        return vec4<f32>(0.0);
    }
    let w_hf = (1.0 - ssr_hit.a) * hf_hit.a;
    let terr_lin = (ssr_hit.rgb * ssr_hit.a + hf_hit.rgb * w_hf)
        / max(ssr_hit.a + w_hf, 1.0e-5);
    return vec4<f32>(terr_lin * raw_a, raw_a);
}
