@fragment
fn fs_wet(in: WaterVertexOutput) -> @location(0) vec4<f32> {
    let n = water_terrain_normal(dpdx(in.world_pos), dpdy(in.world_pos));
    let footprint = water_footprint(in.world_pos);
    if (under_water(in) || in.level.y <= 0.0) {
        discard;
    }
    let cr = water_grid(in.world_pos);
    let still = in.level.x - min_depth() - smooth_floor(cr);
    var fetch_tex = vec2<f32>(1.0, 0.0);
    var has_fetch = false;
    var depth = still;
    if (abs(still) <= SHORE_BAND) {
        if (water.reflection_extra.z > 0.0 && water.fft.x > 0.5 && water.fetch.x >= 0.5) {
            fetch_tex = fetch_sample(cr).xy;
            has_fetch = true;
        }
        depth = still
            + swash_with_fetch(in.world_pos, cr, footprint, fetch_tex.x) * shore_band_fade(still);
    }
    var fog = 1.0;
    if (scene.fog.a != 0.0 || scene.fog_height.x != 0.0) {
        fog = height_fog_factor(in.clip_position, in.world_pos);
    }
    let wlight = active_water_light();
    let sun_vis = water_sun_visibility(in.world_pos);
    let terms = wet_sand_terms_with_sun_and_fog(
        in,
        n,
        shore_wetness(in, depth),
        wlight,
        sun_vis,
        fog,
    );
    var add = terms.rgb;
    var keep = terms.a;
    if (water.extinction.w > 0.5 && depth > 0.0) {
        if (!has_fetch) {
            fetch_tex = fetch_sample(cr).xy;
        }
        let cover = coverage_from_g(fetch_tex.y);
        let ray = normalize(in.world_pos - scene.camera_pos.xyz);
        let mu = max(-ray.y, 0.05);
        let eff_depth = depth * cover;
        let path = eff_depth / mu;
        let column = water_column_full(
            in.world_pos - ray * path,
            ray,
            eff_depth,
            path,
            mu,
            sun_vis,
            wlight,
        );
        let t = dot(column[0], vec3<f32>(1.0 / 3.0));
        let water_share = smoothstep(0.0, 0.01, depth);
        add = mix(terms.rgb, column[1] * fog, water_share);
        keep = keep * mix(1.0, t, fog * water_share);
    }
    if (SCENE_ENCODE_SRGB) {
        return vec4<f32>(scene_encode_srgb(add), pow(clamp(keep, 0.0, 1.0), 1.0 / 2.2));
    }
    return vec4<f32>(add, keep);
}
