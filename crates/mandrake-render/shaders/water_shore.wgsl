fn water_terrain_normal(world_dx: vec3<f32>, world_dy: vec3<f32>) -> vec3<f32> {
    let n_raw = cross(world_dy, world_dx);
    let len = length(n_raw);
    if (len < 1.0e-5) {
        return vec3<f32>(0.0, 1.0, 0.0);
    }
    let n = n_raw / len;
    return select(-n, n, n.y >= 0.0);
}

fn eval_gerstner_swell_unshoaled_y(world_xz: vec2<f32>, fetch_r: f32) -> f32 {
    if (water.swell_wave.x <= 1.0e-4 || water.fft.x < 0.5) {
        return 0.0;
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
        return 0.0;
    }
    let l0 = max(water.swell_wave.y, 2.0);
    let t = water.glint.w;
    let k = vec3<f32>(WATER_TAU / l0, WATER_TAU / (l0 * 0.63), WATER_TAU / (l0 * 0.41));
    let pt = fract(vec3<f32>(t) * (sqrt(vec3<f32>(WATER_G) * k) / WATER_TAU)) * WATER_TAU;
    var out_y = 0.0;
    if (amp_open_u > 1.0e-4) {
        let p0 = k.x * dot(vec2<f32>(cos(theta_base), sin(theta_base)), pos_m) - pt.x;
        let p1 = k.y * dot(vec2<f32>(cos(theta_base + 0.34), sin(theta_base + 0.34)), pos_m) - pt.y;
        let p2 = k.z * dot(vec2<f32>(cos(theta_base - 0.42), sin(theta_base - 0.42)), pos_m) - pt.z;
        out_y += amp_open_u * (0.55 * sin(p0) + 0.30 * sin(p1) + 0.22 * sin(p2));
    }
    if (amp_shore_u > 1.0e-4) {
        let exp_s = exp(-max(sf.y, 0.0) / 7.0);
        let phi_d = sf.y + 4.55 * (1.0 - exp_s);
        let eta = 1.10 * sin(0.085 * pos_m.x + 0.063 * pos_m.y) + 0.70 * sin(-0.113 * pos_m.x + 0.097 * pos_m.y);
        let sp = onshore_dir * (-phi_d + 0.35 * eta) + vec2<f32>(-onshore_dir.y, onshore_dir.x) * (0.55 * eta);
        let ts = atan2(onshore_dir.y, onshore_dir.x);
        let s0 = k.x * dot(vec2<f32>(cos(ts), sin(ts)), sp) - pt.x;
        let s1 = k.y * dot(vec2<f32>(cos(ts + 0.22), sin(ts + 0.22)), sp) - pt.y;
        let s2 = k.z * dot(vec2<f32>(cos(ts - 0.25), sin(ts - 0.25)), sp) - pt.z;
        out_y += amp_shore_u * (0.55 * sin(s0) + 0.30 * sin(s1) + 0.22 * sin(s2));
    }
    return out_y;
}

fn swash_from_ripple(turns: f32, waves: f32, ripple_h: f32) -> f32 {
    let amount = water.reflection_extra.z;
    if (amount <= 0.0) {
        return 0.0;
    }
    let wobble_scale = select(1.0, 0.2, water.fft.x > 0.5);
    var h = water.wobble.x * sin(WATER_TAU * fract(turns)) * water.falloff.z * wobble_scale;
    if (water.ripple.x > 0.5) {
        h += ripple_h;
    }
    if (water.fft.x > 0.5) {
        h += waves / max(water.fetch.z, 1.0e-6);
    }
    return h * amount;
}

fn swash_with_waves(cr: vec2<f32>, turns: f32, waves: f32) -> f32 {
    let amount = water.reflection_extra.z;
    if (amount <= 0.0) {
        return 0.0;
    }
    var ripple_h = 0.0;
    if (water.ripple.x > 0.5) {
        let dims = vec2<f32>(textureDimensions(t_ripple));
        let uv = (cr - water.ripple.yz) * water.ripple.w / dims;
        if (all(uv > vec2<f32>(0.0)) && all(uv < vec2<f32>(1.0))) {
            ripple_h = textureSampleLevel(t_ripple, s_clamp_linear, uv, 0.0).r;
        }
    }
    return swash_from_ripple(turns, waves, ripple_h);
}

fn swash_with_fetch(world: vec3<f32>, cr: vec2<f32>, footprint: f32, fetch_r: f32) -> f32 {
    let amount = water.reflection_extra.z;
    if (amount <= 0.0) {
        return 0.0;
    }
    let turns = (water.phase.x + cr.x * water.phase.y + cr.y * water.phase.z) / 65536.0;
    var waves = 0.0;
    if (water.fft.x > 0.5) {
        let k_p = fetch_peak_from_r(fetch_r);
        for (var c = 0; c < 3; c++) {
            let cascade = water.cascades[c];
            let keep = peak_weight(cascade.z, k_p);
            if (keep > 0.02) {
                let g = footprint * cascade.x;
                let t = textureSampleGrad(
                    t_waves,
                    s_waves,
                    world.xz * cascade.x,
                    c,
                    vec2<f32>(g, 0.0),
                    vec2<f32>(0.0, g),
                );
                waves += t.w * keep;
            }
        }
        waves += eval_gerstner_swell_unshoaled_y(world.xz, fetch_r) * gerstner_depth_envelope(0.35);
    }
    return swash_with_waves(cr, turns, waves);
}

fn swash(world: vec3<f32>, footprint: f32) -> f32 {
    let amount = water.reflection_extra.z;
    if (amount <= 0.0) {
        return 0.0;
    }
    let cr = water_grid(world);
    var fetch_r = 1.0;
    if (water.fft.x > 0.5 && water.fetch.x >= 0.5) {
        fetch_r = fetch_sample(cr).x;
    }
    return swash_with_fetch(world, cr, footprint, fetch_r);
}

fn shore_band_fade(still: f32) -> f32 {
    return 1.0 - smoothstep(0.55 * SHORE_BAND, SHORE_BAND, abs(still));
}

fn shore_depth_with_waves(still: f32, turns: f32, waves: f32, ripple_h: f32) -> f32 {
    if (abs(still) > SHORE_BAND) {
        return still;
    }
    return still + swash_from_ripple(turns, waves, ripple_h) * shore_band_fade(still);
}

fn shore_depth_from_still(world: vec3<f32>, still: f32, footprint: f32) -> f32 {
    if (abs(still) > SHORE_BAND) {
        return still;
    }
    return still + swash(world, footprint) * shore_band_fade(still);
}

fn shore_depth(world: vec3<f32>, level: f32, footprint: f32) -> f32 {
    let still = level - min_depth() - smooth_floor(water_grid(world));
    return shore_depth_from_still(world, still, footprint);
}
