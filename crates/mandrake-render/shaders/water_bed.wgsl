@group(3) @binding(9)
var t_submerged: texture_2d<f32>;

@group(3) @binding(10)
var t_submerged_height: texture_2d<f32>;

struct BedGeometry {
    shore: f32,
    depth: f32,
    cover: f32,
    mu: f32,
    path: f32,
    surface_point: vec3<f32>,
    shift: vec2<f32>,
};

struct BedShadeOut {
    color: vec3<f32>,
    wlight: WaterLight,
    sun_vis: f32,
    caustics: vec3<f32>,
    col_surf: WaterColumnSurface,
};

fn bed_geometry(in: WaterVertexOutput, footprint: f32) -> BedGeometry {
    let drawn_depth = in.level.x - min_depth() - in.world_pos.y;
    var shore = drawn_depth;
    if (drawn_depth < SHORE_BAND) {
        shore = mix(
            shore_depth(in.world_pos, in.level.x, footprint),
            drawn_depth,
            smoothstep(0.5 * SHORE_BAND, SHORE_BAND, drawn_depth),
        );
    }
    let smooth_depth = select(0.0, max(shore, 0.0), in.level.y > 0.999);
    let cover = coverage_at(water_grid(in.world_pos));
    let depth = smooth_depth * cover;
    let ray = normalize(in.world_pos - scene.camera_pos.xyz);
    let mu = max(-ray.y, 0.05);
    let path = depth / mu;
    let surface_point = in.world_pos - ray * path;
    let shift = refraction_shift(in, ray, surface_point, depth, footprint);
    return BedGeometry(shore, depth, cover, mu, path, surface_point, shift);
}

fn bed_shade(
    in: WaterVertexOutput,
    g: BedGeometry,
    footprint: f32,
    terrain_normal: vec3<f32>,
    texel: vec3<f32>,
) -> BedShadeOut {
    let blurred = blurred_bed(in.uv + g.shift, g.path * water.reflection_extra.y * water.grid.z);
    let bed = mix(texel, blurred.rgb, blurred.a);
    var wet = 1.0;
    if (g.shore < 0.01 || in.level.y <= 0.999) {
        wet = shore_wetness(in, select(-1.0, g.shore, in.level.y > 0.999));
    }
    let wet_bed_linear = srgb_to_linear(bed) * (1.0 - water.wet.y * wet);
    let water_share = smoothstep(0.0, 0.01, g.depth);
    let wlight = active_water_light();
    let need_sun_vis = water.extinction.w > 0.5 || water_share < 1.0;
    let sun_vis = select(1.0, water_sun_visibility(g.surface_point), need_sun_vis);
    var color: vec3<f32>;
    var caustics = vec3<f32>(1.0);
    var col_surf = WaterColumnSurface(
        vec3<f32>(0.0),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
        vec3<f32>(1.0),
        vec3<f32>(0.0),
    );
    if (water.extinction.w > 0.5) {
        let ray = normalize(in.world_pos - scene.camera_pos.xyz);
        col_surf = prepare_water_column_surface(g.surface_point, g.mu);
        let water_part = eval_water_column(col_surf, ray, g.depth, g.path, g.mu, sun_vis, wlight);
        caustics = caustic_multiplier(in.world_pos, g.depth, g.path, footprint, sun_vis, wlight);
        color = scene_encode_srgb(wet_bed_linear * caustics * water_part[0] + water_part[1]);
    } else {
        color = tuned_bed(scene_encode_srgb(wet_bed_linear), g.surface_point, g.path, g.depth);
    }
    let shallow_sun_lift = select(
        vec3<f32>(0.0),
        (1.0 - smoothstep(0.0, 0.35, g.depth))
            * (vec3<f32>(0.0, 0.035, 0.0) + sun_shadow.sun_dir_intensity.xyz * 0.05),
        sun_shadow.shadow_params.x > 0.0,
    );
    let lighting = eval_terrain_lighting(in.world_pos + shallow_sun_lift, terrain_normal);
    let under = apply_terrain_lighting_and_fog(
        color,
        in.clip_position,
        g.surface_point,
        lighting,
    ).rgb;
    var out_color = under;
    if (water_share < 1.0) {
        let flats = wet_sand_on_with_sun(
            in,
            terrain_normal,
            apply_terrain_lighting_and_fog(bed, in.clip_position, in.world_pos, lighting).rgb,
            wet,
            wlight,
            sun_vis,
        );
        out_color = mix(flats, under, water_share);
    }
    return BedShadeOut(out_color, wlight, sun_vis, caustics, col_surf);
}

fn bed_shade_with_geometry(
    in: WaterVertexOutput,
    g: BedGeometry,
    footprint: f32,
    terrain_normal: vec3<f32>,
    uv_dx: vec2<f32>,
    uv_dy: vec2<f32>,
    affine_uv: vec2<f32>,
    affine_dx: vec2<f32>,
    affine_dy: vec2<f32>,
) -> BedShadeOut {
    let texel = landscape_color_grad(
        in.clip_position,
        in.uv + g.shift,
        uv_dx,
        uv_dy,
        affine_uv + g.shift,
        affine_dx,
        affine_dy,
    );
    return bed_shade(in, g, footprint, terrain_normal, texel);
}

fn bed_color_with_geometry(
    in: WaterVertexOutput,
    g: BedGeometry,
    footprint: f32,
    terrain_normal: vec3<f32>,
    uv_dx: vec2<f32>,
    uv_dy: vec2<f32>,
    affine_uv: vec2<f32>,
    affine_dx: vec2<f32>,
    affine_dy: vec2<f32>,
) -> vec3<f32> {
    return bed_shade_with_geometry(
        in,
        g,
        footprint,
        terrain_normal,
        uv_dx,
        uv_dy,
        affine_uv,
        affine_dx,
        affine_dy,
    ).color;
}

fn blurred_bed(uv: vec2<f32>, radius: f32) -> vec4<f32> {
    let texels = vec2<f32>(textureDimensions(t_diffuse));
    let cells = vec2<f32>(textureDimensions(t_floor)) - vec2<f32>(1.0);
    let size = radius * texels.x / cells.x;
    if (size <= 0.5) {
        return vec4<f32>(0.0);
    }
    let r = vec2<f32>(radius) / cells;
    var sum = textureSampleLevel(t_diffuse, s_diffuse, uv, 0.0).rgb;
    sum += textureSampleLevel(t_diffuse, s_diffuse, uv + vec2<f32>(r.x, 0.4 * r.y), 0.0).rgb;
    sum += textureSampleLevel(t_diffuse, s_diffuse, uv - vec2<f32>(0.4 * r.x, r.y), 0.0).rgb;
    sum += textureSampleLevel(t_diffuse, s_diffuse, uv - vec2<f32>(r.x, 0.4 * r.y), 0.0).rgb;
    sum += textureSampleLevel(t_diffuse, s_diffuse, uv + vec2<f32>(0.4 * r.x, r.y), 0.0).rgb;
    return vec4<f32>(sum * 0.2, smoothstep(0.5, 2.0, size));
}

fn water_refraction_normal(
    world: vec3<f32>,
    cr: vec2<f32>,
    depth: f32,
    footprint: f32,
) -> vec3<f32> {
    let ripple = ripple_slope(cr);
    var dh_dcol = 0.0;
    var dh_drow = 0.0;
    var wind_xy = vec2<f32>(0.0);
    if (water.fft.x > 0.5) {
        var fetch_r = 1.0;
        if (water.fetch.x >= 0.5) {
            fetch_r = fetch_sample(cr).x;
        }
        let k_p = fetch_peak_from_r(fetch_r);
        for (var c = 1; c < 3; c++) {
            let cascade = water.cascades[c];
            let pw = peak_weight(cascade.z, k_p);
            if (pw > 0.01) {
                let keep = sqrt(tanh(cascade.y * max(depth, 1.0e-4))) * pw;
                let g = footprint * cascade.x;
                let t = textureSampleGrad(
                    t_waves,
                    s_waves,
                    world.xz * cascade.x,
                    c,
                    vec2<f32>(g, 0.0),
                    vec2<f32>(0.0, g),
                );
                wind_xy += t.xy * keep;
            }
        }
        let local = gust_at(world);
        wind_xy *= local;
        wind_xy += eval_gerstner_swell(world.xz, depth, fetch_r).slope_xz * 0.20;
        let shore_cfg = clamp(water.flow_foam.w, 0.0, 1.0);
        if (shore_cfg > 1.0e-4 && depth > 0.0) {
            let sf = smooth_floor_sample(cr);
            let shore_mag = length(sf.zw);
            if (shore_mag > 1.0e-4) {
                let per_cell = max(water.fetch.z, 0.2);
                let depth_m = depth * per_cell;
                let fp_m = footprint * per_cell;
                let pos_m = world.xz * per_cell;
                let onshore_dir = sf.zw / shore_mag;
                let exp_s = exp(-max(sf.y, 0.0) / 7.0);
                let phi_d = sf.y + 4.55 * (1.0 - exp_s);
                let dphi_dd = 1.0 + 0.65 * exp_s;
                let k1 = WATER_TAU / 3.1;
                let ke1 = fp_m * k1 * dphi_dd;
                let aa1 = 1.0 / (1.0 + 2.6 * ke1 * ke1);
                let shoal1 = sqrt(tanh(k1 * max(depth_m, 1.0e-3))) * smoothstep(0.01, 0.12, depth_m);
                let eta1 = 0.65 * sin(0.21 * pos_m.x + 0.16 * pos_m.y)
                    + 0.42 * sin(-0.27 * pos_m.x + 0.23 * pos_m.y);
                let pt1 = fract(water.glint.w * (sqrt(WATER_G * k1) / WATER_TAU)) * WATER_TAU;
                let phi1 = -k1 * (phi_d - 0.35 * eta1) - pt1;
                let s1 = sin(phi1);
                let c1 = cos(phi1);
                let dh1 = c1 + 0.36 * (2.0 * s1 * c1) + 0.16 * (c1 * c1 - s1 * s1);
                let gust_mod = 0.58 + 0.42 * clamp(local, 0.0, 1.8);
                wind_xy += onshore_dir * (0.048 * shore_cfg * shore_mag * shoal1 * aa1 * dphi_dd * gust_mod * dh1);
            }
        }
    } else {
        let turns = (water.phase.x + cr.x * water.phase.y + cr.y * water.phase.z) / 65536.0;
        let wave = cos(WATER_TAU * fract(turns));
        let mip_fade = 1.0 / (1.0 + 2.5 * footprint * water.grid.z);
        let k = water.wobble.x * wave * WATER_TAU / 65536.0 * water.wobble.y
            * wave_scale(depth) * water.falloff.z * mip_fade;
        dh_dcol = k * water.phase.y;
        dh_drow = k * water.phase.z;
    }
    let dh_dx = -(dh_dcol + ripple.x) * water.grid.z + wind_xy.x;
    let dh_dz = (dh_drow + ripple.y) * water.grid.z + wind_xy.y;
    return normalize(vec3<f32>(-dh_dx, 1.0, -dh_dz));
}

fn refraction_shift(
    in: WaterVertexOutput,
    ray: vec3<f32>,
    surface_point: vec3<f32>,
    depth: f32,
    footprint: f32,
) -> vec2<f32> {
    if (water.refraction.x < 0.5 || depth <= 0.0) {
        return vec2<f32>(0.0);
    }
    let cr_surf = water_grid(surface_point);
    let n = water_refraction_normal(surface_point, cr_surf, depth, footprint);
    var r = refract(ray, n, water.refraction.z);
    if (dot(r, r) < 1.0e-6) {
        r = ray;
    }
    let down = max(-r.y, 0.05);
    var t = depth / down;
    let p = surface_point + r * t;
    let floor_height = smooth_floor(water_grid(p));
    t = max(surface_point.y - floor_height, 0.0) / down;
    let hit = surface_point + r * t;
    let dims = vec2<f32>(textureDimensions(t_floor)) - vec2<f32>(1.0);
    var cells = water_grid(hit) - water_grid(in.world_pos);
    cells = clamp(cells, vec2<f32>(-2.0), vec2<f32>(2.0));
    let fade = smoothstep(0.0, max(water.wobble.w, 1.0e-4), depth);
    return cells / dims * water.refraction.y * fade;
}

fn tuned_bed(bed: vec3<f32>, surface_point: vec3<f32>, path: f32, depth: f32) -> vec3<f32> {
    let t = vec3<f32>(1.0) - exp(-water.absorb.rgb * path);
    let floor_share = water.falloff.x * smoothstep(0.0, max(water.wobble.w, 1.0e-4), depth);
    let absorbed = mix(vec3<f32>(floor_share), vec3<f32>(water.falloff.y), t);
    return mix(bed, water_color_at(surface_point), absorbed);
}

fn ripple_caustic_laplacian(cr: vec2<f32>) -> f32 {
    if (water.ripple.x < 0.5) {
        return 0.0;
    }
    let dims = vec2<f32>(textureDimensions(t_ripple));
    let uv = (cr - water.ripple.yz) * water.ripple.w / dims;
    if (any(uv <= vec2<f32>(0.0)) || any(uv >= vec2<f32>(1.0))) {
        return 0.0;
    }
    let e = vec2<f32>(1.0) / dims;
    let h0 = textureSampleLevel(t_ripple, s_clamp_linear, uv, 0.0).r;
    let hpx = textureSampleLevel(t_ripple, s_clamp_linear, uv + vec2<f32>(e.x, 0.0), 0.0).r;
    let hmx = textureSampleLevel(t_ripple, s_clamp_linear, uv - vec2<f32>(e.x, 0.0), 0.0).r;
    let hpy = textureSampleLevel(t_ripple, s_clamp_linear, uv + vec2<f32>(0.0, e.y), 0.0).r;
    let hmy = textureSampleLevel(t_ripple, s_clamp_linear, uv - vec2<f32>(0.0, e.y), 0.0).r;
    let inv_dx = water.ripple.w * water.grid.z;
    return (hpx + hmx + hpy + hmy - 4.0 * h0) * (inv_dx * inv_dx);
}

fn caustic_multiplier(
    bed_pos: vec3<f32>,
    depth: f32,
    path: f32,
    footprint: f32,
    sun_vis: f32,
    wlight: WaterLight,
) -> vec3<f32> {
    let strength = water.optics.x;
    let has_dir = wlight.specular > 0.0 || wlight.sun_coupled;
    if (strength <= 0.0 || depth <= 0.015 || sun_vis <= 0.005 || !has_dir) {
        return vec3<f32>(1.0);
    }
    let day_weight = select(
        clamp(
            1.0 - 0.80 * clamp(scene.ambient_tint.a, 0.0, 1.0)
                * (1.0 - dot(scene.ambient_tint.rgb, vec3<f32>(0.299, 0.587, 0.114))),
            0.0,
            1.0,
        ),
        1.0,
        wlight.sun_coupled || water.optics.z > 0.5,
    );
    let shallow_ramp = smoothstep(0.015, 0.14, depth);
    let aa_fade = 1.0 / (1.0 + 18.0 * footprint * footprint * water.grid.z * water.grid.z);
    let turbidity_factor = water.selective_absorption.w;
    let depth_atten = exp(-path * (0.55 + 0.45 * turbidity_factor));
    let envelope = strength * sun_vis * day_weight * shallow_ramp * aa_fade * depth_atten;
    if (envelope <= 0.012) {
        return vec3<f32>(1.0);
    }

    var l_refr = refract(-wlight.dir, vec3<f32>(0.0, 1.0, 0.0), water.refraction.z);
    if (dot(l_refr, l_refr) < 1.0e-6) {
        l_refr = -wlight.dir;
    }
    let t_sun = depth / max(-l_refr.y, 0.25);
    let p_sun = bed_pos - l_refr * t_sun;
    let cr_sun = water_grid(p_sun);

    var div_r = 0.0;
    var div_g = 0.0;
    var div_b = 0.0;
    if (water.fft.x > 0.5) {
        var fetch_r = 1.0;
        var flow_vel = vec2<f32>(0.0);
        if (water.fetch.x >= 0.5 || water.flow_foam.x > 0.0) {
            let fetch_tex = fetch_sample(cr_sun);
            if (water.fetch.x >= 0.5) {
                fetch_r = fetch_tex.x;
            }
            flow_vel = decode_flow_dir(fetch_tex.zw) * water.flow_foam.x;
        }
        let per_cell = max(water.fetch.z, 0.2);
        let k_p = fetch_peak_from_r(fetch_r);
        let local_scale = gust_at(p_sun) * per_cell;
        let blur_fp = max(footprint, 0.035 * t_sun);

        var div1 = 0.0;
        let c1 = water.cascades[1];
        let pw1 = peak_weight(c1.z, k_p);
        if (pw1 > 0.01) {
            let g1 = blur_fp * c1.x;
            let keep1 = sqrt(tanh(c1.y * max(depth, 1.0e-4))) * pw1;
            div1 = textureSampleGrad(
                t_waves,
                s_waves,
                p_sun.xz * c1.x,
                4,
                vec2<f32>(g1, 0.0),
                vec2<f32>(0.0, g1),
            ).w * keep1;
        }

        var d2_r = 0.0;
        var d2_g = 0.0;
        var d2_b = 0.0;
        let c2 = water.cascades[2];
        let pw2 = peak_weight(c2.z, k_p);
        if (pw2 > 0.01) {
            let g2 = blur_fp * c2.x;
            let ddx2 = vec2<f32>(g2, 0.0);
            let ddy2 = vec2<f32>(0.0, g2);
            let keep2 = sqrt(tanh(c2.y * max(depth, 1.0e-4))) * pw2;
            let horiz_sun = l_refr.xz;
            let h_len = length(horiz_sun);
            let disp_dir = select(
                vec2<f32>(0.70710678, 0.70710678),
                horiz_sun / max(h_len, 1.0e-5),
                h_len > 1.0e-4,
            );
            let disp_step = disp_dir
                * clamp(0.018 * t_sun + 0.012 / per_cell, 0.008 / per_cell, 0.09 / per_cell);
            if (dot(flow_vel, flow_vel) > 1.0e-6) {
                let period = 3.2;
                let p0 = fract(water.glint.w / period);
                let p1 = fract(p0 + 0.5);
                let w_phase = abs(2.0 * p0 - 1.0);
                let norm_w = inverseSqrt(max((1.0 - w_phase) * (1.0 - w_phase) + w_phase * w_phase, 0.25));
                let pos_a = p_sun.xz - flow_vel * ((p0 - 0.5) * period);
                let pos_b = p_sun.xz - flow_vel * ((p1 - 0.5) * period);
                let da = textureSampleGrad(t_waves, s_waves, pos_a * c2.x, 5, ddx2, ddy2).w;
                let db = textureSampleGrad(t_waves, s_waves, pos_b * c2.x, 5, ddx2, ddy2).w;
                let mid = mix(da, db, w_phase) * norm_w;
                let pos_dom = select(pos_a, pos_b, w_phase > 0.5);
                let d_dom = select(da, db, w_phase > 0.5);
                let d_off = textureSampleGrad(
                    t_waves,
                    s_waves,
                    (pos_dom + disp_step) * c2.x,
                    5,
                    ddx2,
                    ddy2,
                ).w;
                let chroma = (d_off - d_dom) * 0.42;
                d2_r = (mid - chroma) * keep2;
                d2_g = mid * keep2;
                d2_b = (mid + chroma) * keep2;
            } else {
                let s_neg = textureSampleGrad(
                    t_waves,
                    s_waves,
                    (p_sun.xz - disp_step) * c2.x,
                    5,
                    ddx2,
                    ddy2,
                ).w;
                let s_pos = textureSampleGrad(
                    t_waves,
                    s_waves,
                    (p_sun.xz + disp_step) * c2.x,
                    5,
                    ddx2,
                    ddy2,
                ).w;
                let s_mid = 0.5 * (s_neg + s_pos);
                d2_r = mix(s_mid, s_neg, 0.52) * keep2;
                d2_g = s_mid * keep2;
                d2_b = mix(s_mid, s_pos, 0.52) * keep2;
            }
        }

        div_r = (div1 + d2_r) * local_scale;
        div_g = (div1 + d2_g) * local_scale;
        div_b = (div1 + d2_b) * local_scale;
    }
    let lap_rip = ripple_caustic_laplacian(cr_sun);
    let div_rgb = vec3<f32>(div_r + lap_rip, div_g + lap_rip, div_b + lap_rip);
    let focus_dist = clamp(t_sun, 0.08, 0.85) * 0.248;
    let u_rgb = clamp(div_rgb * focus_dist, vec3<f32>(-0.62), vec3<f32>(0.95));
    let raw = vec3<f32>(1.0) / max(vec3<f32>(1.0) + u_rgb, vec3<f32>(0.38)) - vec3<f32>(1.0);
    var delta = raw / (vec3<f32>(1.0) + max(raw, vec3<f32>(0.0)) * 0.35);
    if (wlight.sun_coupled) {
        let sun_lin = srgb_to_linear(clamp(wlight.color_srgb, vec3<f32>(0.0), vec3<f32>(1.5)));
        let norm_sun = sun_lin / max(max(sun_lin.r, max(sun_lin.g, sun_lin.b)), 1.0e-3);
        delta = select(delta, delta * mix(vec3<f32>(1.0), norm_sun, 0.45), delta > vec3<f32>(0.0));
    }
    return max(vec3<f32>(1.0) + delta * envelope, vec3<f32>(0.45));
}

fn physical_bed_with_caustics_sun(
    linear_bed: vec3<f32>,
    bed_pos: vec3<f32>,
    surface_point: vec3<f32>,
    depth: f32,
    path: f32,
    mu: f32,
    footprint: f32,
    wlight: WaterLight,
    sun_vis: f32,
) -> vec3<f32> {
    let ray = normalize(bed_pos - scene.camera_pos.xyz);
    let water_part = water_column_full(surface_point, ray, depth, path, mu, sun_vis, wlight);
    let caustics = caustic_multiplier(bed_pos, depth, path, footprint, sun_vis, wlight);
    return scene_encode_srgb(linear_bed * caustics * water_part[0] + water_part[1]);
}

fn physical_bed_with_caustics(
    linear_bed: vec3<f32>,
    bed_pos: vec3<f32>,
    surface_point: vec3<f32>,
    depth: f32,
    path: f32,
    mu: f32,
    footprint: f32,
) -> vec3<f32> {
    let sun_vis = water_sun_visibility(surface_point);
    let wlight = active_water_light();
    return physical_bed_with_caustics_sun(
        linear_bed,
        bed_pos,
        surface_point,
        depth,
        path,
        mu,
        footprint,
        wlight,
        sun_vis,
    );
}

fn physical_bed_linear(
    linear_bed: vec3<f32>,
    surface_point: vec3<f32>,
    path: f32,
    mu: f32,
) -> vec3<f32> {
    let water_part = water_column(surface_point, path, mu);
    return scene_encode_srgb(linear_bed * water_part[0] + water_part[1]);
}

fn physical_bed(bed: vec3<f32>, surface_point: vec3<f32>, path: f32, mu: f32) -> vec3<f32> {
    return physical_bed_linear(srgb_to_linear(bed), surface_point, path, mu);
}

@fragment
fn fs_bed_under(in: WaterVertexOutput) -> @location(0) vec4<f32> {
    let world_dx = dpdx(in.world_pos);
    let world_dy = dpdy(in.world_pos);
    let uv_dx = dpdx(in.uv);
    let uv_dy = dpdy(in.uv);
    let affine_uv = in.affine.xy / in.affine.z;
    let affine_dx = dpdx(affine_uv);
    let affine_dy = dpdy(affine_uv);
    if (!under_water(in)) {
        discard;
    }
    let footprint = max(length(world_dx), length(world_dy));
    let terrain_normal = terrain_surface_normal(world_dx, world_dy);
    let g = bed_geometry(in, footprint);
    let shaded = bed_shade_with_geometry(
        in,
        g,
        footprint,
        terrain_normal,
        uv_dx,
        uv_dy,
        affine_uv,
        affine_dx,
        affine_dy,
    );
    let out_c = over_submerged(in, g, uv_dx, uv_dy, shaded);
    return vec4<f32>(water_dithered(out_c, in.clip_position.xy), 1.0);
}

@fragment
fn fs_bed_under_detail(in: WaterDetailVertexOutput) -> @location(0) vec4<f32> {
    let base = detail_as_water_vertex(in);
    let world_dx = dpdx(in.world_pos);
    let world_dy = dpdy(in.world_pos);
    let uv_dx = dpdx(in.uv);
    let uv_dy = dpdy(in.uv);
    let affine_uv = in.affine.xy / in.affine.z;
    let affine_dx = dpdx(affine_uv);
    let affine_dy = dpdy(affine_uv);
    let c0_dx = dpdx(in.coord0);
    let c0_dy = dpdy(in.coord0);
    let c1_dx = dpdx(in.coord1);
    let c1_dy = dpdy(in.coord1);
    let c2_dx = dpdx(in.coord2);
    let c2_dy = dpdy(in.coord2);
    if (!under_water(base)) {
        discard;
    }
    let footprint = max(length(world_dx), length(world_dy));
    let terrain_normal = terrain_surface_normal(world_dx, world_dy);
    let g = bed_geometry(base, footprint);
    let texel = landscape_color_grad(
        in.clip_position,
        in.uv + g.shift,
        uv_dx,
        uv_dy,
        affine_uv + g.shift,
        affine_dx,
        affine_dy,
    );
    let factor = water_detail_factor(
        in.coord0,
        in.coord1,
        in.coord2,
        c0_dx,
        c0_dy,
        c1_dx,
        c1_dy,
        c2_dx,
        c2_dy,
        in.layers,
        in.weights,
        uv_dx,
        uv_dy,
        g.shift,
    );
    let shaded = bed_shade(base, g, footprint, terrain_normal, texel * factor);
    let out_c = over_submerged(base, g, uv_dx, uv_dy, shaded);
    return vec4<f32>(water_dithered(out_c, in.clip_position.xy), 1.0);
}

override WATER_DITHER_LEVELS: f32 = 255.0;

fn water_dither(frag: vec2<f32>) -> f32 {
    let p = floor(frag);
    let n = fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
    return (n - 0.5) / WATER_DITHER_LEVELS;
}

fn water_dithered(linear: vec3<f32>, frag: vec2<f32>) -> vec3<f32> {
    let d = vec3<f32>(water_dither(frag));
    if (water.surface.w < 0.5) {
        let code = clamp(scene_encode_srgb(linear) + d, vec3<f32>(0.0), vec3<f32>(1.0));
        return srgb_to_linear(code);
    }
    return water_out(linear) + d;
}

fn over_submerged(
    in: WaterVertexOutput,
    g: BedGeometry,
    uv_dx: vec2<f32>,
    uv_dy: vec2<f32>,
    shaded: BedShadeOut,
) -> vec3<f32> {
    if (water.extinction.w < 0.5) {
        return shaded.color;
    }
    let dims = vec2<i32>(textureDimensions(t_submerged));
    let max_px = dims - vec2<i32>(1);
    let px = clamp(vec2<i32>(in.clip_position.xy), vec2<i32>(0), max_px);
    var s = textureLoad(t_submerged, px, 0);
    var hy = vec4<f32>(0.0);
    let cover = g.cover;
    if (water.refraction.x >= 0.5 && g.depth > 0.0) {
        let bed_px_shift = clamp(
            uv_to_screen_shift(g.shift, uv_dx, uv_dy),
            vec2<f32>(-14.0),
            vec2<f32>(14.0),
        );
        if (s.a > 0.004) {
            hy = textureLoad(t_submerged_height, px, 0);
            let h0 = hy.r / max(hy.g, 1.0e-4);
            let sub0 = max(in.level.x - min_depth() - h0, 0.0) * cover;
            let ratio = clamp(sub0 / max(g.depth, 1.0e-3), 0.0, 1.0);
            let shifted = clamp(
                vec2<i32>(round(vec2<f32>(px) + bed_px_shift * ratio)),
                vec2<i32>(0),
                max_px,
            );
            if (any(shifted != px)) {
                let s_cand = textureLoad(t_submerged, shifted, 0);
                if (s_cand.a > 0.004) {
                    s = s_cand;
                    hy = textureLoad(t_submerged_height, shifted, 0);
                }
            }
        } else if (dot(bed_px_shift, bed_px_shift) > 0.25) {
            let edge_px = clamp(
                vec2<i32>(round(vec2<f32>(px) + bed_px_shift * 0.6)),
                vec2<i32>(0),
                max_px,
            );
            let s_cand = textureLoad(t_submerged, edge_px, 0);
            if (s_cand.a > 0.004) {
                let hy_cand = textureLoad(t_submerged_height, edge_px, 0);
                let h_cand = hy_cand.r / max(hy_cand.g, 1.0e-4);
                let sub_cand = max(in.level.x - min_depth() - h_cand, 0.0) * cover;
                if (sub_cand > 0.015) {
                    s = s_cand;
                    hy = hy_cand;
                }
            }
        }
    }
    if (s.a <= 0.004) {
        return shaded.color;
    }
    if (hy.g <= 0.0) {
        hy = textureLoad(t_submerged_height, px, 0);
    }
    let height = hy.r / max(hy.g, 1.0e-4);
    let ray = normalize(in.world_pos - scene.camera_pos.xyz);
    let mu = max(-ray.y, 0.05);
    let depth = max(in.level.x - min_depth() - height, 0.0) * cover;
    let path = depth / mu;
    let eye = scene.camera_pos.xyz;
    let point = eye + ray * ((height - eye.y) / min(ray.y, -1.0e-4));
    let surface_point = point - ray * path;
    let colour = clamp(s.rgb / s.a, vec3<f32>(0.0), vec3<f32>(1.0));
    let linear_colour = select(colour, srgb_to_linear(colour), water.surface.w >= 0.5);
    let water_part = eval_water_column(
        shaded.col_surf,
        ray,
        depth,
        path,
        mu,
        shaded.sun_vis,
        shaded.wlight,
    );
    let caustics = select(
        vec3<f32>(1.0),
        mix(vec3<f32>(1.0), shaded.caustics, clamp(depth / max(g.depth, 1.0e-3), 0.0, 1.0)),
        depth > 0.015 && g.depth > 0.015,
    );
    var seen = scene_encode_srgb(linear_colour * caustics * water_part[0] + water_part[1]);
    if (scene.fog_height.x != 0.0) {
        seen = mix(scene.fog.rgb, seen, height_fog_factor(in.clip_position, surface_point));
    }
    return mix(shaded.color, srgb_to_linear(seen), clamp(s.a, 0.0, 1.0));
}
