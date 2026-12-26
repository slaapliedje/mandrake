@group(3) @binding(2)
var t_water_color: texture_2d<f32>;

@group(3) @binding(3)
var t_cell_light: texture_2d<f32>;

@group(3) @binding(7)
var t_fetch: texture_2d<f32>;

@group(3) @binding(11)
var t_smooth_floor: texture_2d<f32>;

@group(3) @binding(12)
var s_clamp_linear: sampler;

override WATER_DITHER_LEVELS: f32 = 255.0;

struct LowBedLight {
    dir: vec3<f32>,
    color_srgb: vec3<f32>,
    specular: f32,
    sun_coupled: bool,
};

fn water_grid(world: vec3<f32>) -> vec2<f32> {
    return vec2<f32>(
        (water.grid.x - world.x) * water.grid.z,
        (world.z + water.grid.y) * water.grid.z,
    );
}

fn smooth_floor(cr_in: vec2<f32>) -> f32 {
    let dims = vec2<f32>(textureDimensions(t_smooth_floor));
    let uv = (clamp(cr_in * 4.0, vec2<f32>(0.0), dims - vec2<f32>(1.0)) + vec2<f32>(0.5)) / dims;
    return textureSampleLevel(t_smooth_floor, s_clamp_linear, uv, 0.0).x;
}

fn coverage_at(cr: vec2<f32>) -> f32 {
    let dims = vec2<f32>(textureDimensions(t_fetch));
    let g = textureSampleLevel(t_fetch, s_clamp_linear, (cr + vec2<f32>(0.5)) / dims, 0.0).y;
    return smoothstep(1.0, 2.5, g * 16.0 - 8.0);
}

fn active_water_light() -> LowBedLight {
    if (sun_shadow.shadow_params.x > 0.0 && water.optics.z <= 0.5) {
        let sun_len = length(sun_shadow.sun_dir_intensity.xyz);
        let dir = select(
            water.light.xyz,
            sun_shadow.sun_dir_intensity.xyz / max(sun_len, 1.0e-5),
            sun_len > 1.0e-4,
        );
        let sun_gain = 0.65 + 0.55 * max(sun_shadow.sun_dir_intensity.w, 0.0);
        let color_srgb = sun_shadow.sun_color_shadow.rgb * water.light_color.rgb * sun_gain;
        return LowBedLight(dir, color_srgb, water.optics.w, true);
    }
    return LowBedLight(water.light.xyz, water.light_color.rgb, water.light.w, false);
}

fn water_color_at(surface_point: vec3<f32>) -> vec3<f32> {
    if (water.absorb.w < 0.5) {
        return water.water_color.rgb;
    }
    let dims = vec2<f32>(textureDimensions(t_floor)) - vec2<f32>(1.0);
    let uv = water_grid(surface_point) / dims;
    return textureSampleLevel(t_water_color, s_diffuse, uv, 0.0).rgb * water.water_color.a;
}

fn cell_light_at(surface_point: vec3<f32>) -> vec3<f32> {
    let dims = vec2<f32>(textureDimensions(t_cell_light));
    let uv = water_grid(surface_point) / dims;
    return textureSampleLevel(t_cell_light, s_diffuse, uv, 0.0).rgb * 2.0;
}

fn tuned_bed(bed: vec3<f32>, surface_point: vec3<f32>, path: f32, depth: f32) -> vec3<f32> {
    let t = vec3<f32>(1.0) - exp(-water.absorb.rgb * path);
    let floor_share = water.falloff.x * smoothstep(0.0, max(water.wobble.w, 1.0e-4), depth);
    let absorbed = mix(vec3<f32>(floor_share), vec3<f32>(water.falloff.y), t);
    return mix(bed, water_color_at(surface_point), absorbed);
}

fn low_water_column(
    surface_point: vec3<f32>,
    ray: vec3<f32>,
    depth: f32,
    path: f32,
    mu: f32,
) -> array<vec3<f32>, 2> {
    let light = cell_light_at(surface_point);
    var tint = vec3<f32>(1.0);
    if (water.backscatter.w > 0.5) {
        let w = srgb_to_linear(water_color_at(surface_point));
        tint = w / max(max(w.r, max(w.g, w.b)), 1.0e-4);
    }
    let b = water.backscatter.rgb + water.particle.x * tint;
    let c_up = max(water.extinction.rgb + b, vec3<f32>(1.0e-5));
    let k_amb = c_up * (1.0 + 0.65 * mu);
    let t_up = exp(-c_up * path);

    let wlight = active_water_light();
    let has_dir = wlight.specular > 0.0 || wlight.sun_coupled;
    let l_y = select(0.55, max(wlight.dir.y, 0.22), has_dir);
    let a_sel = water.selective_absorption.rgb;
    let t_down = exp(-a_sel * (0.40 * (depth / l_y)));
    let t_bed = t_up * t_down;

    var in_scatter = light * 0.58 * (b * 0.5 / k_amb) * (vec3<f32>(1.0) - exp(-k_amb * path));
    if (has_dir) {
        var l_down = refract(-wlight.dir, vec3<f32>(0.0, 1.0, 0.0), water.refraction.z);
        if (dot(l_down, l_down) < 1.0e-6) {
            l_down = -wlight.dir;
        }
        let cos_scatter = clamp(dot(l_down, -ray), -1.0, 1.0);
        let g_hg = 0.42;
        let hg_denom = max(1.0 + g_hg * g_hg - 2.0 * g_hg * cos_scatter, 0.08);
        let ph_hg = (1.0 - g_hg * g_hg) / (hg_denom * sqrt(hg_denom));
        let k_sun = c_up + (a_sel * 0.42 + b) * (mu / max(-l_down.y, 0.35));
        let sss_boost = 0.42 + 0.48 * min(water.optics.y, 1.5);
        var sun_col_tint = vec3<f32>(1.0);
        if (wlight.sun_coupled) {
            let sl = srgb_to_linear(clamp(wlight.color_srgb, vec3<f32>(0.0), vec3<f32>(1.5)));
            sun_col_tint = mix(vec3<f32>(1.0), sl, 0.35);
        }
        in_scatter += light * sun_col_tint * (sss_boost * min(ph_hg, 1.65))
            * (b * 0.5 / k_sun) * (vec3<f32>(1.0) - exp(-k_sun * path));
    }
    return array<vec3<f32>, 2>(t_bed, in_scatter);
}

fn water_dithered(linear: vec3<f32>, frag: vec2<f32>) -> vec3<f32> {
    let p = floor(frag);
    let n = fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
    let d = vec3<f32>((n - 0.5) / WATER_DITHER_LEVELS);
    if (water.surface.w < 0.5) {
        let code = clamp(scene_encode_srgb(linear) + d, vec3<f32>(0.0), vec3<f32>(1.0));
        return srgb_to_linear(code);
    }
    return scene_encode_srgb(linear) + d;
}

fn low_bed_shade(
    in: WaterVertexOutput,
    terrain_normal: vec3<f32>,
    texel: vec3<f32>,
) -> vec3<f32> {
    let cr = water_grid(in.world_pos);
    let min_d = water.reflection_extra.w;
    let drawn_depth = in.level.x - min_d - in.world_pos.y;
    var shore = drawn_depth;
    if (drawn_depth < SHORE_BAND) {
        let still = in.level.x - min_d - smooth_floor(cr);
        shore = mix(
            still,
            drawn_depth,
            smoothstep(0.5 * SHORE_BAND, SHORE_BAND, drawn_depth),
        );
    }
    let depth = select(0.0, max(shore, 0.0), in.level.y > 0.999) * coverage_at(cr);
    let ray = normalize(in.world_pos - scene.camera_pos.xyz);
    let mu = max(-ray.y, 0.05);
    let path = depth / mu;
    let surface_point = in.world_pos - ray * path;
    var color: vec3<f32>;
    if (water.extinction.w > 0.5) {
        let water_part = low_water_column(surface_point, ray, depth, path, mu);
        color = scene_encode_srgb(srgb_to_linear(texel) * water_part[0] + water_part[1]);
    } else {
        color = tuned_bed(texel, surface_point, path, depth);
    }
    let shallow_sun_lift = select(
        vec3<f32>(0.0),
        (1.0 - smoothstep(0.0, 0.35, depth))
            * (vec3<f32>(0.0, 0.035, 0.0) + sun_shadow.sun_dir_intensity.xyz * 0.05),
        sun_shadow.shadow_params.x > 0.0,
    );
    let lighting = eval_terrain_lighting(in.world_pos + shallow_sun_lift, terrain_normal);
    let under = apply_terrain_lighting_and_fog(
        color,
        in.clip_position,
        surface_point,
        lighting,
    ).rgb;
    return water_dithered(under, in.clip_position.xy);
}

@fragment
fn fs_low_bed_under(in: WaterVertexOutput) -> @location(0) vec4<f32> {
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
    let terrain_normal = terrain_surface_normal(world_dx, world_dy);
    let texel = landscape_color_grad(
        in.clip_position,
        in.uv,
        uv_dx,
        uv_dy,
        affine_uv,
        affine_dx,
        affine_dy,
    );
    return vec4<f32>(low_bed_shade(in, terrain_normal, texel), 1.0);
}

@fragment
fn fs_low_bed_under_detail(in: WaterDetailVertexOutput) -> @location(0) vec4<f32> {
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
    let terrain_normal = terrain_surface_normal(world_dx, world_dy);
    let texel = landscape_color_grad(
        in.clip_position,
        in.uv,
        uv_dx,
        uv_dy,
        affine_uv,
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
        vec2<f32>(0.0),
    );
    return vec4<f32>(low_bed_shade(base, terrain_normal, texel * factor), 1.0);
}
