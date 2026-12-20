@group(1) @binding(0)
var t_diffuse: texture_2d<f32>;

@group(1) @binding(1)
var s_diffuse: sampler;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) cell_flags: u32,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) affine: vec3<f32>,
    @location(2) world_pos: vec3<f32>,
};

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    out.clip_position = scene.view_proj * vec4<f32>(in.position, 1.0);
    out.uv = in.uv;
    out.world_pos = in.position;
    out.affine = vec3<f32>(in.uv * out.clip_position.w, out.clip_position.w);
    return out;
}

const SAMPLING_SOFTWARE: u32 = 1u;
const SAMPLING_BICUBIC: u32 = 2u;
const SAMPLING_SHARP: u32 = 3u;

const SOFTWARE_NEIGHBOUR_DX: u32 = 0x91949464u;
const SOFTWARE_NEIGHBOUR_DY: u32 = 0x6a955401u;

fn software_landscape_grad(
    clip_position: vec4<f32>,
    uv: vec2<f32>,
    uv_dx: vec2<f32>,
    uv_dy: vec2<f32>,
) -> vec3<f32> {
    let at = uv + uv_dx * (floor(clip_position.x / 2.0) * 2.0 - clip_position.x)
        - uv_dy * 0.5;
    let dims = vec2<i32>(textureDimensions(t_diffuse));
    let t = at * vec2<f32>(dims);
    let texel = vec2<i32>(floor(t));
    let frac = vec2<i32>(floor((t - floor(t)) * 4.0));
    let shift = u32(frac.y * 4 + frac.x) * 2u;
    let n = vec2<i32>(
        i32((SOFTWARE_NEIGHBOUR_DX >> shift) & 3u) - 1,
        i32((SOFTWARE_NEIGHBOUR_DY >> shift) & 3u) - 1,
    );
    let last = dims - vec2<i32>(1);
    let a = textureLoad(t_diffuse, clamp(texel, vec2<i32>(0), last), 0).rgb;
    let b = textureLoad(t_diffuse, clamp(texel + n, vec2<i32>(0), last), 0).rgb;
    return (a + b) * 0.5;
}

fn software_landscape(clip_position: vec4<f32>, affine: vec3<f32>) -> vec3<f32> {
    let uv = affine.xy / affine.z;
    return software_landscape_grad(clip_position, uv, dpdx(uv), dpdy(uv));
}

const FILTER_FADE_END: f32 = 1.41421356;

fn catmull_rom(uv: vec2<f32>) -> vec3<f32> {
    let dims = vec2<i32>(textureDimensions(t_diffuse));
    let c = uv * vec2<f32>(dims) - vec2<f32>(0.5);
    let base = floor(c);
    let wx = catmull_rom_weights(c.x - base.x);
    let wy = catmull_rom_weights(c.y - base.y);
    let first = vec2<i32>(base) - vec2<i32>(1);
    let last = dims - vec2<i32>(1);
    var sum = vec3<f32>(0.0);
    for (var j = 0; j < 4; j++) {
        for (var i = 0; i < 4; i++) {
            let at = clamp(first + vec2<i32>(i, j), vec2<i32>(0), last);
            sum += wx[i] * wy[j] * textureLoad(t_diffuse, at, 0).rgb;
        }
    }
    return clamp(sum, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn filtered_landscape_grad(
    mode: u32,
    uv: vec2<f32>,
    uv_dx: vec2<f32>,
    uv_dy: vec2<f32>,
    linear: vec3<f32>,
) -> vec3<f32> {
    let dims = vec2<f32>(textureDimensions(t_diffuse));
    let t = uv * dims;
    let t_dx = uv_dx * dims;
    let t_dy = uv_dy * dims;
    let rho = max(length(t_dx), length(t_dy));
    if (!(rho < FILTER_FADE_END)) {
        return linear;
    }
    var filtered: vec3<f32>;
    if (mode == SAMPLING_BICUBIC) {
        filtered = catmull_rom(uv);
    } else {
        let rate = vec2<f32>(length(vec2<f32>(t_dx.x, t_dy.x)), length(vec2<f32>(t_dx.y, t_dy.y)));
        filtered = textureSampleLevel(t_diffuse, s_diffuse, sharp_coord(t, rate) / dims, 0.0).rgb;
    }
    return mix(filtered, linear, clamp((rho - 1.0) / (FILTER_FADE_END - 1.0), 0.0, 1.0));
}

fn terrain_surface_normal(world_dx: vec3<f32>, world_dy: vec3<f32>) -> vec3<f32> {
    let n_raw = cross(world_dy, world_dx);
    let len = length(n_raw);
    if (len < 1.0e-5) {
        return vec3<f32>(0.0, 1.0, 0.0);
    }
    let n = n_raw / len;
    return select(-n, n, n.y >= 0.0);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let normal = terrain_surface_normal(dpdx(in.world_pos), dpdy(in.world_pos));
    let color = landscape_color(in.clip_position, in.uv, in.affine);
    return scene_out(lit_and_fogged_with_normal(color, in.clip_position, in.world_pos, normal));
}

fn landscape_color(clip_position: vec4<f32>, uv: vec2<f32>, affine: vec3<f32>) -> vec3<f32> {
    let sampling = u32(scene.render_params.x);
    if (sampling == SAMPLING_SOFTWARE) {
        return software_landscape(clip_position, affine);
    }
    var color = textureSample(t_diffuse, s_diffuse, uv).rgb;
    if (sampling != 0u) {
        color = filtered_landscape_grad(sampling, uv, dpdx(uv), dpdy(uv), color);
    }
    return color;
}

fn landscape_color_grad(
    clip_position: vec4<f32>,
    uv: vec2<f32>,
    uv_dx: vec2<f32>,
    uv_dy: vec2<f32>,
    affine_uv: vec2<f32>,
    affine_dx: vec2<f32>,
    affine_dy: vec2<f32>,
) -> vec3<f32> {
    let sampling = u32(scene.render_params.x);
    if (sampling == SAMPLING_SOFTWARE) {
        return software_landscape_grad(clip_position, affine_uv, affine_dx, affine_dy);
    }
    var color = textureSampleGrad(t_diffuse, s_diffuse, uv, uv_dx, uv_dy).rgb;
    if (sampling != 0u) {
        color = filtered_landscape_grad(sampling, uv, uv_dx, uv_dy, color);
    }
    return color;
}

fn lit_and_fogged(color_in: vec3<f32>, clip_position: vec4<f32>, world_pos: vec3<f32>) -> vec4<f32> {
    return lit_and_fogged_at_normal(
        color_in,
        clip_position,
        world_pos,
        world_pos,
        vec3<f32>(0.0, 1.0, 0.0),
    );
}

fn lit_and_fogged_with_normal(
    color_in: vec3<f32>,
    clip_position: vec4<f32>,
    world_pos: vec3<f32>,
    normal: vec3<f32>,
) -> vec4<f32> {
    return lit_and_fogged_at_normal(color_in, clip_position, world_pos, world_pos, normal);
}

fn terrain_apply_night(base: vec3<f32>, light_sum: vec3<f32>, neg_sum: vec3<f32>) -> vec3<f32> {
    let compressed = light_sum / (vec3<f32>(1.0) + light_sum * 0.22);
    var out = base * (scene.ambient_tint.rgb + compressed);
    if (any(neg_sum > vec3<f32>(0.0))) {
        out = out * exp(-neg_sum * 1.2);
    }
    return out;
}

fn terrain_apply_night_sun(
    base: vec3<f32>,
    light_sum: vec3<f32>,
    neg_sum: vec3<f32>,
    shadow_tint: vec3<f32>,
    sun_term: vec3<f32>,
) -> vec3<f32> {
    let light_compressed = light_sum / (vec3<f32>(1.0) + light_sum * 0.22);
    let sun_compressed = sun_term / (vec3<f32>(1.0) + sun_term * 0.55);
    var out = base * (scene.ambient_tint.rgb * shadow_tint + light_compressed + sun_compressed);
    if (any(neg_sum > vec3<f32>(0.0))) {
        out = out * exp(-neg_sum * 1.2);
    }
    return out;
}

fn terrain_apply_day(base: vec3<f32>, bounce: vec3<f32>, neg_sum: vec3<f32>) -> vec3<f32> {
    let luma = dot(base, vec3<f32>(0.299, 0.587, 0.114));
    let albedo_response = base * 0.85 + vec3<f32>(luma * 0.15);
    let added = bounce * albedo_response;
    var out = clamp(base + added / (vec3<f32>(1.0) + added * 0.65), vec3<f32>(0.0), vec3<f32>(1.0));
    if (any(neg_sum > vec3<f32>(0.0))) {
        out = out * exp(-neg_sum * 2.4);
    }
    return out;
}

fn terrain_apply_day_sun(
    base: vec3<f32>,
    bounce: vec3<f32>,
    neg_sum: vec3<f32>,
    shadow_tint: vec3<f32>,
    sun_term: vec3<f32>,
) -> vec3<f32> {
    let luma = dot(base, vec3<f32>(0.299, 0.587, 0.114));
    let albedo_response = base * 0.85 + vec3<f32>(luma * 0.15);
    let added = bounce * albedo_response + base * sun_term;
    var out = clamp(
        base * shadow_tint + added / (vec3<f32>(1.0) + added * 0.65),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    if (any(neg_sum > vec3<f32>(0.0))) {
        out = out * exp(-neg_sum * 2.4);
    }
    return out;
}

fn lit_and_fogged_at(
    color_in: vec3<f32>,
    clip_position: vec4<f32>,
    world_pos: vec3<f32>,
    fog_pos: vec3<f32>,
) -> vec4<f32> {
    return lit_and_fogged_at_normal(
        color_in,
        clip_position,
        world_pos,
        fog_pos,
        vec3<f32>(0.0, 1.0, 0.0),
    );
}

struct TerrainLighting {
    light_sum: vec3<f32>,
    night_neg: vec3<f32>,
    bounce: vec3<f32>,
    day_neg: vec3<f32>,
    sun_term: vec3<f32>,
    night_shadow_tint: vec3<f32>,
    day_shadow_tint: vec3<f32>,
    ambient_blend: f32,
    need_day: bool,
    sun_enabled: bool,
    is_active: bool,
};

fn eval_terrain_lighting(world_pos: vec3<f32>, normal: vec3<f32>) -> TerrainLighting {
    var out: TerrainLighting;
    let ambient_blend = clamp(scene.ambient_tint.a, 0.0, 1.0);
    let need_night = ambient_blend > 0.0;
    let need_day = ambient_blend < 1.0 && scene.light_params.y != 0u;
    let sun_enabled = sun_shadow.shadow_params.x > 0.0;
    out.light_sum = vec3<f32>(0.0);
    out.night_neg = vec3<f32>(0.0);
    out.bounce = vec3<f32>(0.0);
    out.day_neg = vec3<f32>(0.0);
    out.sun_term = vec3<f32>(0.0);
    out.night_shadow_tint = vec3<f32>(1.0);
    out.day_shadow_tint = vec3<f32>(1.0);
    out.ambient_blend = ambient_blend;
    out.need_day = need_day;
    out.sun_enabled = sun_enabled;
    out.is_active = need_night || need_day || sun_enabled;
    if (!out.is_active) {
        return out;
    }
    let count = min(scene.light_params.x, 16u);
    if ((need_night || need_day) && count > 0u) {
        for (var i = 0u; i < count; i = i + 1u) {
            let light = scene.lights[i];
            let radius = light.pos.w;
            let delta = light.pos.xyz - world_pos;
            let d2 = dot(delta, delta);
            let r2 = radius * radius;
            if (d2 < r2 && radius > 0.0) {
                let d = sqrt(d2);
                let norm_d = 1.0 - d / radius;
                let norm_d2 = norm_d * norm_d;
                let night_weight = select(0.0, light.color.w * (norm_d2 / (1.0 + 0.045 * (d2 + 0.15))), need_night);
                let day_weight = select(0.0, light.color.w * (norm_d2 / (1.0 + 0.09 * d2)), need_day);
                var shadow = 1.0;
                if (max(abs(night_weight), abs(day_weight)) > 0.004) {
                    shadow = point_light_shadow_visibility(world_pos, i, vec3<f32>(0.0, 0.05, 0.0));
                }
                if (need_night) {
                    if (night_weight >= 0.0) {
                        out.light_sum += light.color.rgb * (night_weight * shadow);
                    } else {
                        out.night_neg += light.color.rgb * (-night_weight * shadow);
                    }
                }
                if (need_day) {
                    if (day_weight >= 0.0) {
                        out.bounce += light.color.rgb * (day_weight * shadow);
                    } else {
                        out.day_neg += light.color.rgb * (-day_weight * shadow);
                    }
                }
            }
        }
    }
    if (sun_enabled) {
        let sun_dir = sun_shadow.sun_dir_intensity.xyz;
        let sun_intensity = sun_shadow.sun_dir_intensity.w;
        let sun_color = sun_shadow.sun_color_shadow.rgb;
        let sun_shadow_strength = sun_shadow.sun_color_shadow.w;
        let n = select(-normal, normal, normal.y >= 0.0);
        let ndotl_raw = dot(n, sun_dir);
        let ndotl = clamp((sun_dir.y + 0.55) / 1.55, 0.0, 1.0);
        let vis = sun_shadow_visibility_biased(world_pos, n * 0.012 + sun_dir * 0.045, ndotl_raw);
        let ambient_luma = dot(scene.ambient_tint.rgb, vec3<f32>(0.299, 0.587, 0.114));
        out.night_shadow_tint = sun_sky_shadow_tint(sun_shadow_strength, vis, ambient_luma, true);
        out.day_shadow_tint = sun_sky_shadow_tint(sun_shadow_strength, vis, ambient_luma, false);
        out.sun_term = sun_color * (sun_intensity * ndotl * vis);
    }
    return out;
}

fn apply_terrain_lighting_and_fog(
    color_in: vec3<f32>,
    clip_position: vec4<f32>,
    fog_pos: vec3<f32>,
    lighting: TerrainLighting,
) -> vec4<f32> {
    var color = color_in;
    if (lighting.is_active) {
        if (lighting.sun_enabled) {
            if (lighting.ambient_blend >= 1.0) {
                color = terrain_apply_night_sun(
                    color,
                    lighting.light_sum,
                    lighting.night_neg,
                    lighting.night_shadow_tint,
                    lighting.sun_term,
                );
            } else if (lighting.ambient_blend > 0.0) {
                let night_lit = terrain_apply_night_sun(
                    color,
                    lighting.light_sum,
                    lighting.night_neg,
                    lighting.night_shadow_tint,
                    lighting.sun_term,
                );
                let day_lit = terrain_apply_day_sun(
                    color,
                    lighting.bounce,
                    lighting.day_neg,
                    lighting.day_shadow_tint,
                    lighting.sun_term,
                );
                color = mix(day_lit, night_lit, lighting.ambient_blend);
            } else {
                color = terrain_apply_day_sun(
                    color,
                    lighting.bounce,
                    lighting.day_neg,
                    lighting.day_shadow_tint,
                    lighting.sun_term,
                );
            }
        } else if (lighting.ambient_blend >= 1.0) {
            color = terrain_apply_night(color, lighting.light_sum, lighting.night_neg);
        } else if (lighting.ambient_blend > 0.0) {
            let night_lit = terrain_apply_night(color, lighting.light_sum, lighting.night_neg);
            var day_lit = color;
            if (lighting.need_day) {
                day_lit = terrain_apply_day(color, lighting.bounce, lighting.day_neg);
            }
            color = mix(day_lit, night_lit, lighting.ambient_blend);
        } else {
            color = terrain_apply_day(color, lighting.bounce, lighting.day_neg);
        }
    }
    if (scene.fog.a != 0.0 || scene.fog_height.x != 0.0) {
        color = mix(scene.fog.rgb, color, height_fog_factor(clip_position, fog_pos));
    }
    return vec4<f32>(srgb_to_linear(max(color, vec3<f32>(0.0))), 1.0);
}

fn lit_and_fogged_at_normal(
    color_in: vec3<f32>,
    clip_position: vec4<f32>,
    world_pos: vec3<f32>,
    fog_pos: vec3<f32>,
    normal: vec3<f32>,
) -> vec4<f32> {
    let lighting = eval_terrain_lighting(world_pos, normal);
    return apply_terrain_lighting_and_fog(color_in, clip_position, fog_pos, lighting);
}

@group(2) @binding(0)
var t_detail: texture_2d_array<f32>;

@group(2) @binding(1)
var s_detail: sampler;

struct DetailVertexInput {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) cell_flags: u32,
    @location(3) coord0: vec2<f32>,
    @location(4) coord1: vec2<f32>,
    @location(5) coord2: vec2<f32>,
    @location(6) layers: u32,
    @location(7) weights: vec4<f32>,
};

struct DetailVertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) affine: vec3<f32>,
    @location(2) world_pos: vec3<f32>,
    @location(3) coord0: vec2<f32>,
    @location(4) coord1: vec2<f32>,
    @location(5) coord2: vec2<f32>,
    @location(6) @interpolate(flat) layers: u32,
    @location(7) weights: vec3<f32>,
};

@vertex
fn vs_detail(in: DetailVertexInput) -> DetailVertexOutput {
    var out: DetailVertexOutput;
    out.clip_position = scene.view_proj * vec4<f32>(in.position, 1.0);
    out.uv = in.uv;
    out.world_pos = in.position;
    out.affine = vec3<f32>(in.uv * out.clip_position.w, out.clip_position.w);
    out.coord0 = in.coord0;
    out.coord1 = in.coord1;
    out.coord2 = in.coord2;
    out.layers = in.layers;
    out.weights = in.weights.xyz;
    return out;
}

fn detail_term(coord: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, layer: u32) -> vec3<f32> {
    return 2.0 * textureSampleGrad(t_detail, s_detail, coord, layer, dx, dy).rgb - vec3<f32>(1.0);
}

@fragment
fn fs_detail(in: DetailVertexOutput) -> @location(0) vec4<f32> {
    let normal = terrain_surface_normal(dpdx(in.world_pos), dpdy(in.world_pos));
    let c0_dx = dpdx(in.coord0);
    let c0_dy = dpdy(in.coord0);
    let c1_dx = dpdx(in.coord1);
    let c1_dy = dpdy(in.coord1);
    let c2_dx = dpdx(in.coord2);
    let c2_dy = dpdy(in.coord2);
    let color = landscape_color(in.clip_position, in.uv, in.affine);
    var factor = vec3<f32>(1.0);
    if (in.weights.x > 0.0) {
        factor += detail_term(in.coord0, c0_dx, c0_dy, in.layers & 0xffu) * in.weights.x;
    }
    if (in.weights.y > 0.0) {
        factor += detail_term(in.coord1, c1_dx, c1_dy, (in.layers >> 8u) & 0xffu) * in.weights.y;
    }
    if (in.weights.z > 0.0) {
        factor += detail_term(in.coord2, c2_dx, c2_dy, (in.layers >> 16u) & 0xffu) * in.weights.z;
    }
    return scene_out(lit_and_fogged_with_normal(color * factor, in.clip_position, in.world_pos, normal));
}
