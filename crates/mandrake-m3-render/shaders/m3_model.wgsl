struct M3LightUniforms {
    shadow_color: vec4<f32>,
    ambient_color: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    fill_dir: vec4<f32>,
    fill_color: vec4<f32>,
};

@group(1) @binding(0)
var t_diffuse: texture_2d<f32>;

@group(1) @binding(1)
var s_diffuse: sampler;

@group(1) @binding(2)
var t_material_mask: texture_2d<f32>;

struct M3LocalLightsUniforms {
    count: vec4<u32>,
    lights: array<PointLight, 60>,
};

@group(2) @binding(0)
var<uniform> m3_light: M3LightUniforms;

@group(2) @binding(1)
var t_envmap: texture_2d<f32>;

@group(2) @binding(2)
var s_envmap: sampler;

@group(2) @binding(3)
var<uniform> m3_local_lights: M3LocalLightsUniforms;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) alpha: f32,
};

struct InstanceInput {
    @location(4) model_col0: vec4<f32>,
    @location(5) model_col1: vec4<f32>,
    @location(6) model_col2: vec4<f32>,
    @location(7) model_col3: vec4<f32>,
    @location(8) tint: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) world_pos: vec3<f32>,
    @location(2) normal: vec3<f32>,
    @location(3) alpha: f32,
    @location(4) vertex_light: vec3<f32>,
    @location(5) env_uv: vec2<f32>,
    @location(6) @interpolate(flat) tint: vec4<f32>,
};

@vertex
fn vs_main(in: VertexInput, inst: InstanceInput) -> VertexOutput {
    let model_matrix = mat4x4<f32>(
        inst.model_col0,
        inst.model_col1,
        inst.model_col2,
        inst.model_col3,
    );
    var out: VertexOutput;
    let world_pos4 = model_matrix * vec4<f32>(in.position, 1.0);
    out.clip_position = scene.view_proj * world_pos4;
    out.world_pos = world_pos4.xyz;
    let n_raw = (model_matrix * vec4<f32>(in.normal, 0.0)).xyz;
    let n_len = length(n_raw);
    var n = vec3<f32>(0.0, 1.0, 0.0);
    if (n_len > 1.0e-5) {
        n = n_raw / n_len;
    }
    out.normal = n;

    // The original engine evaluates directional and hemisphere lighting per vertex and
    // Gouraud-interpolates the clamped RGB color across each triangle.
    let hemi = clamp(0.5 + n.y * 0.5, 0.0, 1.0);
    let ndl1 = max(dot(n, m3_light.sun_dir.xyz), 0.0);
    let ndl2 = max(dot(n, m3_light.fill_dir.xyz), 0.0);
    out.vertex_light = clamp(
        m3_light.shadow_color.rgb
            + m3_light.ambient_color.rgb * hemi
            + m3_light.sun_color.rgb * ndl1
            + m3_light.fill_color.rgb * ndl2,
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );

    let view_raw = model_matrix[3].xyz - scene.camera_pos.xyz;
    let view_len = length(view_raw);
    var v_dir = vec3<f32>(0.0, 0.0, 1.0);
    if (view_len > 1.0e-5) {
        v_dir = view_raw / view_len;
    }
    let refl = v_dir - n * (2.0 * dot(n, v_dir));
    let rm = vec3<f32>(-refl.x, refl.z, refl.y + 1.0);
    let inv_m = 0.5 / max(length(rm), 1.0e-5);
    out.env_uv = vec2<f32>(rm.x * inv_m, rm.y * inv_m);

    out.uv = in.uv;
    out.alpha = in.alpha;
    out.tint = inst.tint;
    return out;
}

fn shade_model(
    in: VertexOutput,
    tex: vec4<f32>,
    mask: vec4<f32>,
    env_rgb: vec3<f32>,
    apply_envmap: bool,
) -> vec3<f32> {
    var light_srgb = in.vertex_light;

    let m3_count = min(m3_local_lights.count.x, 60u);
    if (m3_count > 0u) {
        let n = normalize(in.normal);
        for (var i = 0u; i < m3_count; i++) {
            let lp = m3_local_lights.lights[i].pos;
            if (lp.w > 0.001) {
                let to_light = lp.xyz - in.world_pos;
                let dist_sq = dot(to_light, to_light);
                let rad_sq = lp.w * lp.w;
                if (dist_sq < rad_sq) {
                    let dist = sqrt(dist_sq);
                    let lc = m3_local_lights.lights[i].color;
                    let atten = 1.0 - (dist_sq / rad_sq);
                    let ndl = max(dot(n, to_light / max(dist, 0.001)), 0.0);
                    if (ndl > 0.0) {
                        let weight = lc.w * atten;
                        var shadow = 1.0;
                        if (weight * ndl > 0.004) {
                            shadow = point_light_shadow_visibility(in.world_pos, i, n * 0.08);
                        }
                        light_srgb += lc.rgb * (weight * ndl * shadow);
                    }
                }
            }
        }
    } else {
        let count = min(scene.light_params.x, 16u);
        if (count > 0u) {
            let n = normalize(in.normal);
            for (var i = 0u; i < count; i++) {
                let lp = scene.lights[i].pos;
                if (lp.w > 0.001) {
                    let to_light = lp.xyz - in.world_pos;
                    let dist_sq = dot(to_light, to_light);
                    let rad_sq = lp.w * lp.w;
                    if (dist_sq < rad_sq) {
                        let dist = sqrt(dist_sq);
                        let lc = scene.lights[i].color;
                        let atten = 1.0 - (dist_sq / rad_sq);
                        let ndl = max(dot(n, to_light / max(dist, 0.001)), 0.0);
                        if (ndl > 0.0) {
                            let weight = lc.w * atten;
                            var shadow = 1.0;
                            if (weight * ndl > 0.004) {
                                shadow = point_light_shadow_visibility(in.world_pos, i, n * 0.08);
                            }
                            light_srgb += lc.rgb * (weight * ndl * shadow);
                        }
                    }
                }
            }
        }
    }

    let light_clamped = clamp(light_srgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let lit = mix(light_clamped, vec3<f32>(1.0), mask.r);
    var color_srgb = tex.rgb * in.tint.rgb * lit;
    if (apply_envmap && mask.g > 0.001) {
        color_srgb = min(color_srgb + env_rgb * mask.g, vec3<f32>(1.0));
    }
    let f = height_fog_factor(in.clip_position, in.world_pos);
    return mix(scene.fog.rgb, color_srgb, f);
}

@fragment
fn fs_main_opaque(in: VertexOutput) -> @location(0) vec4<f32> {
    let tex = textureSample(t_diffuse, s_diffuse, in.uv);
    let mask = textureSample(t_material_mask, s_diffuse, in.uv);
    let env_rgb = textureSample(t_envmap, s_envmap, in.env_uv).rgb;
    let color_srgb = shade_model(in, tex, mask, env_rgb, true);
    return scene_out(vec4<f32>(srgb_to_linear(color_srgb), 1.0));
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let tex = textureSample(t_diffuse, s_diffuse, in.uv);
    let mask = textureSample(t_material_mask, s_diffuse, in.uv);
    let env_rgb = textureSample(t_envmap, s_envmap, in.env_uv).rgb;
    let alpha = tex.a * in.alpha * in.tint.a;
    if (alpha < 0.5) {
        discard;
    }
    let color_srgb = shade_model(in, tex, mask, env_rgb, true);
    return scene_out(vec4<f32>(srgb_to_linear(color_srgb), 1.0));
}

@fragment
fn fs_main_translucent(in: VertexOutput) -> @location(0) vec4<f32> {
    let tex = textureSample(t_diffuse, s_diffuse, in.uv);
    let mask = textureSample(t_material_mask, s_diffuse, in.uv);
    if (tex.a * in.alpha < 0.5) {
        discard;
    }
    let color_srgb = shade_model(in, tex, mask, vec3<f32>(0.0), false);
    return scene_out(vec4<f32>(srgb_to_linear(color_srgb), clamp(in.tint.a, 0.0, 1.0)));
}

@fragment
fn fs_depth_opaque(_in: VertexOutput) -> @location(0) vec4<f32> {
    return vec4<f32>(0.0);
}

@fragment
fn fs_depth_cutout(in: VertexOutput) -> @location(0) vec4<f32> {
    let tex = textureSample(t_diffuse, s_diffuse, in.uv);
    if (tex.a * in.alpha * in.tint.a < 0.5) {
        discard;
    }
    return vec4<f32>(0.0);
}
