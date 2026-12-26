@group(3) @binding(2)
var t_water_color: texture_2d<f32>;

@group(3) @binding(3)
var t_cell_light: texture_2d<f32>;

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

fn water_out(linear: vec3<f32>) -> vec3<f32> {
    if (water.surface.w < 0.5) {
        return linear;
    }
    return scene_encode_srgb(linear);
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
