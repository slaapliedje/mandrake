struct WaterColumnSurface {
    light: vec3<f32>,
    b: vec3<f32>,
    c_up: vec3<f32>,
    k_amb: vec3<f32>,
    pl_scatter: vec3<f32>,
};

fn prepare_water_column_surface(surface_point: vec3<f32>, mu: f32) -> WaterColumnSurface {
    let light = cell_light_at(surface_point);
    var tint = vec3<f32>(1.0);
    if (water.backscatter.w > 0.5) {
        let w = srgb_to_linear(water_color_at(surface_point));
        tint = w / max(max(w.r, max(w.g, w.b)), 1.0e-4);
    }
    let b = water.backscatter.rgb + water.particle.x * tint;
    let c_up = max(water.extinction.rgb + b, vec3<f32>(1.0e-5));
    let k_amb = c_up * (1.0 + 0.65 * mu);
    var pl_scatter = vec3<f32>(0.0);
    let pl_count = min(scene.light_params.x, 16u);
    if (pl_count > 0u) {
        var local_pl = vec3<f32>(0.0);
        for (var i = 0u; i < pl_count; i = i + 1u) {
            let pl = scene.lights[i];
            let radius = pl.pos.w;
            if (pl.color.w > 0.0 && radius > 0.0) {
                let delta = pl.pos.xyz - surface_point;
                let d2 = dot(delta, delta);
                if (d2 < radius * radius) {
                    let d = sqrt(d2);
                    let norm_d = 1.0 - d / radius;
                    let atten = pl.color.w * (norm_d * norm_d) / (1.0 + 0.09 * (d2 + 0.25));
                    if (atten > 0.004) {
                        let sh = point_light_shadow_visibility(
                            surface_point,
                            i,
                            vec3<f32>(0.0, 0.05, 0.0),
                        );
                        local_pl += srgb_to_linear(max(pl.color.rgb, vec3<f32>(0.0)))
                            * (atten * sh);
                    }
                }
            }
        }
        if (any(local_pl > vec3<f32>(0.0))) {
            let pl_compressed = local_pl / (vec3<f32>(1.0) + local_pl * 0.35);
            pl_scatter = pl_compressed * (b * 0.55 / k_amb);
        }
    }
    return WaterColumnSurface(light, b, c_up, k_amb, pl_scatter);
}

fn eval_water_column(
    col: WaterColumnSurface,
    ray: vec3<f32>,
    depth: f32,
    path: f32,
    mu: f32,
    sun_vis: f32,
    wlight: WaterLight,
) -> array<vec3<f32>, 2> {
    let t_up = exp(-col.c_up * path);

    let has_dir = wlight.specular > 0.0 || wlight.sun_coupled;
    let l_y = select(0.55, max(wlight.dir.y, 0.22), has_dir);
    let s_sun = depth / l_y;
    let a_sel = water.selective_absorption.rgb;
    let t_sun_down = exp(-a_sel * (0.40 * s_sun));
    let t_sky_down = exp(-a_sel * (0.20 * depth));
    let t_down = mix(t_sky_down, t_sun_down, sun_vis);
    let t_bed = t_up * t_down;

    let t_amb = exp(-col.k_amb * path);
    var in_scatter = col.light * 0.58 * (col.b * 0.5 / col.k_amb) * (vec3<f32>(1.0) - t_amb);

    if (has_dir && sun_vis > 0.001) {
        var l_down = refract(-wlight.dir, vec3<f32>(0.0, 1.0, 0.0), water.refraction.z);
        if (dot(l_down, l_down) < 1.0e-6) {
            l_down = -wlight.dir;
        }
        let cos_scatter = clamp(dot(l_down, -ray), -1.0, 1.0);
        let g_hg = 0.42;
        let hg_denom = max(1.0 + g_hg * g_hg - 2.0 * g_hg * cos_scatter, 0.08);
        let ph_hg = (1.0 - g_hg * g_hg) / (hg_denom * sqrt(hg_denom));
        let k_sun = col.c_up + (a_sel * 0.42 + col.b) * (mu / max(-l_down.y, 0.35));
        let t_sun_col = exp(-k_sun * path);
        let sss_boost = 0.42 + 0.48 * min(water.optics.y, 1.5);
        var sun_col_tint = vec3<f32>(1.0);
        if (wlight.sun_coupled) {
            let sl = srgb_to_linear(clamp(wlight.color_srgb, vec3<f32>(0.0), vec3<f32>(1.5)));
            sun_col_tint = mix(vec3<f32>(1.0), sl, 0.35);
        }
        in_scatter += col.light * sun_col_tint * (sss_boost * sun_vis * min(ph_hg, 1.65))
            * (col.b * 0.5 / k_sun) * (vec3<f32>(1.0) - t_sun_col);
    }

    if (path > 1.0e-4 && any(col.pl_scatter > vec3<f32>(0.0))) {
        in_scatter += col.pl_scatter * (vec3<f32>(1.0) - t_up);
    }

    return array<vec3<f32>, 2>(t_bed, in_scatter);
}

fn water_column_full(
    surface_point: vec3<f32>,
    ray: vec3<f32>,
    depth: f32,
    path: f32,
    mu: f32,
    sun_vis: f32,
    wlight: WaterLight,
) -> array<vec3<f32>, 2> {
    let col = prepare_water_column_surface(surface_point, mu);
    return eval_water_column(col, ray, depth, path, mu, sun_vis, wlight);
}

fn water_column(surface_point: vec3<f32>, path: f32, mu: f32) -> array<vec3<f32>, 2> {
    let ray = normalize(surface_point - scene.camera_pos.xyz);
    let sun_vis = water_sun_visibility(surface_point);
    let wlight = active_water_light();
    return water_column_full(surface_point, ray, path * mu, path, mu, sun_vis, wlight);
}
