struct ModelUniforms {
    model_matrix: mat4x4<f32>,
    tint: vec4<f32>,
    shade_kpqr: vec4<f32>,
    shade_xyz: vec4<f32>,
};

@group(1) @binding(0)
var t_diffuse: texture_2d<f32>;

@group(1) @binding(1)
var s_diffuse: sampler;

@group(2) @binding(0)
var<uniform> model: ModelUniforms;

@group(3) @binding(0)
var t_reflection_edge: texture_2d<f32>;

@group(3) @binding(1)
var s_reflection_edge: sampler;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) alpha: f32,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) affine: vec3<f32>,
    @location(3) world_pos: vec3<f32>,
    @location(4) normal: vec3<f32>,
};

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    return model_vertex(in);
}

fn model_vertex(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    let world_pos4 = model.model_matrix * vec4<f32>(in.position, 1.0);
    out.clip_position = scene.view_proj * world_pos4;
    out.world_pos = world_pos4.xyz;
    let n = (model.model_matrix * vec4<f32>(in.normal, 0.0)).xyz;
    let n_len = length(n);
    if (n_len > 1.0e-5) {
        out.normal = n / n_len;
    } else {
        out.normal = vec3<f32>(0.0, 1.0, 0.0);
    }
    out.uv = in.uv;
    out.alpha = in.alpha;
    out.affine = vec3<f32>(in.uv * out.clip_position.w, out.clip_position.w);
    return out;
}

struct KeyedVertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) alpha: f32,
    @location(4) key: f32,
};

const TFL_LAST_BUCKET_MIDDLE: f32 = 45.5;

@vertex
fn vs_keyed(in: KeyedVertexInput) -> VertexOutput {
    var out = model_vertex(VertexInput(in.position, in.normal, in.uv, in.alpha));
    let c = out.clip_position;
    if (c.w > 1e-4 && in.key > 0.0) {
        let eye = scene.camera_pos.xyz;
        let p = eye + (out.world_pos - eye) * (min(in.key, TFL_LAST_BUCKET_MIDDLE) / c.w);
        let cp = scene.view_proj * vec4<f32>(p, 1.0);
        out.clip_position = vec4<f32>(c.xy, cp.z / cp.w * c.w, c.w);
    }
    return out;
}

@vertex
fn vs_reflection(in: VertexInput) -> VertexOutput {
    var out = model_vertex(in);
    out.normal = vec3<f32>(0.0, 1.0, 0.0);
    out.world_pos = fog_point_on_surface(out.world_pos, in.normal.y);
    return out;
}

const SAMPLING_SOFTWARE: u32 = 1u;
const SAMPLING_BICUBIC: u32 = 2u;
const SAMPLING_SHARP: u32 = 3u;

fn software_model_texel(in: VertexOutput) -> vec4<f32> {
    let uv = in.affine.xy / in.affine.z;
    let at = uv - (dpdx(uv) + dpdy(uv)) * 0.5;
    let dims = vec2<i32>(textureDimensions(t_diffuse));
    let coord = clamp(
        vec2<i32>(floor(fract(at) * vec2<f32>(dims))),
        vec2<i32>(0),
        dims - vec2<i32>(1),
    );
    return textureLoad(t_diffuse, coord, 0);
}

const FILTER_FADE_END: f32 = 1.41421356;

fn catmull_rom(uv: vec2<f32>) -> vec4<f32> {
    let dims = vec2<i32>(textureDimensions(t_diffuse));
    let c = uv * vec2<f32>(dims) - vec2<f32>(0.5);
    let base = floor(c);
    let wx = catmull_rom_weights(c.x - base.x);
    let wy = catmull_rom_weights(c.y - base.y);
    let first = vec2<i32>(base) - vec2<i32>(1);
    let last = dims - vec2<i32>(1);
    var sum = vec4<f32>(0.0);
    for (var j = 0; j < 4; j++) {
        for (var i = 0; i < 4; i++) {
            let at = clamp(first + vec2<i32>(i, j), vec2<i32>(0), last);
            sum += wx[i] * wy[j] * textureLoad(t_diffuse, at, 0);
        }
    }
    let a = clamp(sum.a, 0.0, 1.0);
    return vec4<f32>(clamp(sum.rgb / max(sum.a, 1.0), vec3<f32>(0.0), vec3<f32>(a)), a);
}

fn filtered_model_texel(mode: u32, uv: vec2<f32>, linear: vec4<f32>) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(t_diffuse));
    let t = uv * dims;
    let t_dx = dpdx(t);
    let t_dy = dpdy(t);
    let rho = max(length(t_dx), length(t_dy));
    if (!(rho < FILTER_FADE_END)) {
        return linear;
    }
    var filtered: vec4<f32>;
    if (mode == SAMPLING_BICUBIC) {
        filtered = catmull_rom(uv);
    } else {
        let rate = vec2<f32>(length(vec2<f32>(t_dx.x, t_dy.x)), length(vec2<f32>(t_dx.y, t_dy.y)));
        filtered = textureSampleLevel(t_diffuse, s_diffuse, sharp_coord(t, rate) / dims, 0.0);
    }
    return mix(filtered, linear, clamp((rho - 1.0) / (FILTER_FADE_END - 1.0), 0.0, 1.0));
}

fn model_apply_night(base: vec3<f32>, light_sum: vec3<f32>, neg_sum: vec3<f32>) -> vec3<f32> {
    let compressed = light_sum / (vec3<f32>(1.0) + light_sum * 0.22);
    var out = base * (scene.ambient_tint.rgb + compressed);
    if (any(neg_sum > vec3<f32>(0.0))) {
        out = out * exp(-neg_sum * 1.2);
    }
    return out;
}

fn model_apply_night_sun(
    base: vec3<f32>,
    light_sum: vec3<f32>,
    neg_sum: vec3<f32>,
    shadow_tint: vec3<f32>,
    sun_term: vec3<f32>,
    facade_sun: vec3<f32>,
) -> vec3<f32> {
    let base_luma = dot(base, vec3<f32>(0.299, 0.587, 0.114));
    let facade_headroom = clamp(1.30 - base_luma * 1.15, 0.25, 1.10);
    let facade_compressed = (facade_sun * facade_headroom) / (vec3<f32>(1.0) + facade_sun * 0.30);
    let light_compressed = light_sum / (vec3<f32>(1.0) + light_sum * 0.22);
    let sun_compressed = sun_term / (vec3<f32>(1.0) + sun_term * 0.55);
    var out = base * (
        scene.ambient_tint.rgb * shadow_tint
        + light_compressed
        + sun_compressed
        + facade_compressed
    );
    let over = max(out - vec3<f32>(0.78), vec3<f32>(0.0));
    out = min(out, vec3<f32>(0.78)) + over / (vec3<f32>(1.0) + over * 4.55);
    if (any(neg_sum > vec3<f32>(0.0))) {
        out = out * exp(-neg_sum * 1.2);
    }
    return out;
}

fn model_apply_day(base: vec3<f32>, bounce: vec3<f32>, neg_sum: vec3<f32>) -> vec3<f32> {
    let luma = dot(base, vec3<f32>(0.299, 0.587, 0.114));
    let albedo_response = base * 0.85 + vec3<f32>(luma * 0.15);
    let added = bounce * albedo_response;
    var out = base + added / (vec3<f32>(1.0) + added * 0.65);
    if (any(neg_sum > vec3<f32>(0.0))) {
        out = out * exp(-neg_sum * 2.4);
    }
    return out;
}

fn model_apply_day_sun(
    base: vec3<f32>,
    bounce: vec3<f32>,
    neg_sum: vec3<f32>,
    shadow_tint: vec3<f32>,
    sun_term: vec3<f32>,
    facade_sun: vec3<f32>,
) -> vec3<f32> {
    let base_luma = dot(base, vec3<f32>(0.299, 0.587, 0.114));
    let facade_headroom = clamp(1.30 - base_luma * 1.15, 0.25, 1.10);
    let facade_compressed = (facade_sun * facade_headroom) / (vec3<f32>(1.0) + facade_sun * 0.30);
    let albedo_response = base * 0.85 + vec3<f32>(base_luma * 0.15);
    let added = bounce * albedo_response + base * (sun_term + facade_compressed);
    var out = base * shadow_tint + added / (vec3<f32>(1.0) + added * 0.65);
    if (any(neg_sum > vec3<f32>(0.0))) {
        out = out * exp(-neg_sum * 2.4);
    }
    return out;
}

fn shade_model(in: VertexOutput) -> vec4<f32> {
    let sampling = u32(scene.render_params.x);
    var tex_color: vec4<f32>;
    if (sampling == SAMPLING_SOFTWARE) {
        tex_color = software_model_texel(in);
    } else {
        tex_color = textureSample(t_diffuse, s_diffuse, in.uv);
        if (sampling != 0u) {
            tex_color = filtered_model_texel(sampling, in.uv, tex_color);
        }
    }
    if (tex_color.a < 0.5) {
        discard;
    }
    let albedo = tex_color.rgb / tex_color.a;

    let alpha = min(in.alpha, model.tint.a);
    let c = albedo * model.tint.rgb;
    let l = dot(vec3<f32>(0.4, 0.6, 0.2), c);
    var s = c * model.shade_kpqr.x + alpha * model.shade_kpqr.yzw + l * model.shade_xyz.xyz;
    let ambient_blend = clamp(scene.ambient_tint.a, 0.0, 1.0);
    let need_night = ambient_blend > 0.0;
    let need_day = ambient_blend < 1.0 && scene.light_params.y != 0u;
    let sun_enabled = sun_shadow.shadow_params.x > 0.0;
    if (need_night || need_day || sun_enabled) {
        let count = min(scene.light_params.x, 16u);
        var light_sum = vec3<f32>(0.0);
        var night_neg = vec3<f32>(0.0);
        var bounce = vec3<f32>(0.0);
        var day_neg = vec3<f32>(0.0);
        let n_len = length(in.normal);
        let N = select(vec3<f32>(0.0, 1.0, 0.0), in.normal / max(n_len, 1.0e-5), n_len > 1.0e-5);
        if ((need_night || need_day) && count > 0u) {
            for (var i = 0u; i < count; i = i + 1u) {
                let light = scene.lights[i];
                let radius = light.pos.w;
                let to_light = light.pos.xyz - in.world_pos;
                let d2 = dot(to_light, to_light);
                let r2 = radius * radius;
                if (d2 < r2 && radius > 0.0) {
                    let d = max(sqrt(d2), 0.0001);
                    let L = to_light / d;
                    let diff = max(dot(N, L), 0.0);
                    let norm_d = 1.0 - d / radius;
                    let norm_d2 = norm_d * norm_d;
                    let night_weight = select(0.0, light.color.w * (norm_d2 / (1.0 + 0.045 * (d2 + 0.15))), need_night);
                    let day_weight = select(0.0, light.color.w * (norm_d2 / (1.0 + 0.09 * d2)), need_day);
                    let needs_shadow = (need_night && diff > 0.0 && abs(night_weight * diff) > 0.004)
                        || (need_day && abs(day_weight) > 0.004);
                    var shadow = 1.0;
                    if (needs_shadow) {
                        shadow = point_light_shadow_visibility(in.world_pos, i, N * 0.08);
                    }
                    if (need_night && diff > 0.0) {
                        if (night_weight >= 0.0) {
                            light_sum += light.color.rgb * (night_weight * diff * shadow);
                        } else {
                            night_neg += light.color.rgb * (-night_weight * diff * shadow);
                        }
                    }
                    if (need_day) {
                        let wrap_diff = 0.42 + 0.58 * diff;
                        if (day_weight >= 0.0) {
                            bounce += light.color.rgb * (day_weight * wrap_diff * shadow);
                        } else {
                            day_neg += light.color.rgb * (-day_weight * wrap_diff * shadow);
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
            let up_sky = clamp(N.y, 0.0, 1.0);
            let verticality = 1.0 - clamp(abs(N.y), 0.0, 1.0);
            let ndotl_raw = dot(N, sun_dir);
            let direct_cos = max(ndotl_raw, 0.0);
            let ndotl = clamp((ndotl_raw + 0.35) / 1.35, 0.0, 1.0);
            let vis = sun_shadow_visibility_biased(in.world_pos, N * 0.022 + sun_dir * 0.045, ndotl_raw);
            let model_shadow_strength = sun_shadow_strength * (1.0 - 0.52 * up_sky * up_sky);
            let ambient_luma = dot(scene.ambient_tint.rgb, vec3<f32>(0.299, 0.587, 0.114));
            let shade_weight = 1.0 - vis * direct_cos;
            let sky_fill = vec3<f32>(0.82, 0.91, 1.00)
                * (sun_intensity * 0.30 * (0.38 + 0.62 * up_sky) * shade_weight);
            let ground_bounce = sun_color * (sun_intensity * 0.16 * verticality * shade_weight);
            let sun_term = sun_color * (sun_intensity * ndotl * vis) + sky_fill + ground_bounce;
            let facade_sun = sun_color * (sun_intensity * 2.55 * verticality * direct_cos * vis);
            if (ambient_blend >= 1.0) {
                let shadow_tint = sun_sky_shadow_tint(model_shadow_strength, vis, ambient_luma, true);
                s = model_apply_night_sun(s, light_sum, night_neg, shadow_tint, sun_term, facade_sun);
            } else if (ambient_blend > 0.0) {
                let night_tint = sun_sky_shadow_tint(model_shadow_strength, vis, ambient_luma, true);
                let day_tint = sun_sky_shadow_tint(model_shadow_strength, vis, ambient_luma, false);
                let night_lit = model_apply_night_sun(s, light_sum, night_neg, night_tint, sun_term, facade_sun);
                let day_lit = model_apply_day_sun(s, bounce, day_neg, day_tint, sun_term, facade_sun);
                s = mix(day_lit, night_lit, ambient_blend);
            } else {
                let shadow_tint = sun_sky_shadow_tint(model_shadow_strength, vis, ambient_luma, false);
                s = model_apply_day_sun(s, bounce, day_neg, shadow_tint, sun_term, facade_sun);
            }
        } else if (ambient_blend >= 1.0) {
            s = model_apply_night(s, light_sum, night_neg);
        } else if (ambient_blend > 0.0) {
            let night_lit = model_apply_night(s, light_sum, night_neg);
            var day_lit = s;
            if (need_day) {
                day_lit = model_apply_day(s, bounce, day_neg);
            }
            s = mix(day_lit, night_lit, ambient_blend);
        } else {
            s = model_apply_day(s, bounce, day_neg);
        }
    }
    if (scene.fog.a != 0.0 || scene.fog_height.x != 0.0) {
        s = mix(scene.fog.rgb, s, height_fog_factor(in.clip_position, in.world_pos));
    }
    return vec4<f32>(clamp(s, vec3<f32>(0.0), vec3<f32>(1.0)), alpha);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let c = shade_model(in);
    return scene_out(vec4<f32>(srgb_to_linear(c.rgb), c.a));
}

@fragment
fn fs_media_display(in: VertexOutput) -> @location(0) vec4<f32> {
    return shade_model(in);
}

@fragment
fn fs_media_display_soft(in: VertexOutput) -> @location(0) vec4<f32> {
    let c = shade_model(in);
    return vec4<f32>(c.rgb, c.a * reflection_edge_fade(in.clip_position.xy));
}

@fragment
fn fs_main_soft(in: VertexOutput) -> @location(0) vec4<f32> {
    let c = shade_model(in);
    return scene_out(vec4<f32>(srgb_to_linear(c.rgb), c.a * reflection_edge_fade(in.clip_position.xy)));
}
