struct M3DetailUniforms {
    map_cells: vec4<f32>,
    uv_basis: array<vec4<f32>, 16>,
    uv_offset: array<vec4<f32>, 16>,
};

struct M3LocalLightsUniforms {
    count: vec4<u32>,
    lights: array<PointLight, 60>,
};

@group(2) @binding(2)
var t_m3_masks: texture_2d_array<f32>;

@group(2) @binding(3)
var s_m3_masks: sampler;

@group(2) @binding(4)
var<uniform> m3_detail: M3DetailUniforms;

@group(2) @binding(5)
var t_m3_lightmap: texture_2d<f32>;

@group(2) @binding(6)
var<uniform> m3_local_lights: M3LocalLightsUniforms;

fn apply_m3_detail_layer(
    albedo: vec3<f32>,
    layer: u32,
    mask: f32,
    cell: vec2<f32>,
    cell_dx: vec2<f32>,
    cell_dy: vec2<f32>,
) -> vec3<f32> {
    let b = m3_detail.uv_basis[layer];
    let o = m3_detail.uv_offset[layer];
    let duv = vec2<f32>(
        o.x + cell.x * b.x + cell.y * b.y,
        o.y + cell.x * b.z + cell.y * b.w,
    );
    let duv_dx = vec2<f32>(
        cell_dx.x * b.x + cell_dx.y * b.y,
        cell_dx.x * b.z + cell_dx.y * b.w,
    );
    let duv_dy = vec2<f32>(
        cell_dy.x * b.x + cell_dy.y * b.y,
        cell_dy.x * b.z + cell_dy.y * b.w,
    );
    let detail = textureSampleGrad(t_detail, s_detail, duv, layer, duv_dx, duv_dy).rgb;
    return albedo * mix(vec3<f32>(1.0), detail, mask);
}

@fragment
fn fs_m3_detail(in: VertexOutput) -> @location(0) vec4<f32> {
    var albedo = landscape_color(in.clip_position, in.uv, in.affine);
    let cell = in.uv * m3_detail.map_cells.xy;
    let cell_dx = dpdx(cell);
    let cell_dy = dpdy(cell);
    let count = min(u32(m3_detail.map_cells.z), 16u);
    let groups = (count + 3u) >> 2u;
    for (var g = 0u; g < groups; g = g + 1u) {
        let m4 = textureSample(t_m3_masks, s_m3_masks, in.uv, g);
        if (dot(m4, vec4<f32>(1.0)) > 0.002) {
            let base = g << 2u;
            if (m4.x > 0.002 && base < count) {
                albedo = apply_m3_detail_layer(albedo, base, m4.x, cell, cell_dx, cell_dy);
            }
            if (m4.y > 0.002 && base + 1u < count) {
                albedo = apply_m3_detail_layer(albedo, base + 1u, m4.y, cell, cell_dx, cell_dy);
            }
            if (m4.z > 0.002 && base + 2u < count) {
                albedo = apply_m3_detail_layer(albedo, base + 2u, m4.z, cell, cell_dx, cell_dy);
            }
            if (m4.w > 0.002 && base + 3u < count) {
                albedo = apply_m3_detail_layer(albedo, base + 3u, m4.w, cell, cell_dx, cell_dy);
            }
        }
    }

    var light = textureSample(t_m3_lightmap, s_m3_masks, in.uv).rgb;
    let m3_light_count = min(m3_local_lights.count.x, 60u);
    if (m3_light_count > 0u) {
        for (var i = 0u; i < m3_light_count; i = i + 1u) {
            let lp = m3_local_lights.lights[i].pos;
            if (lp.w > 0.001) {
                let delta = lp.xyz - in.world_pos;
                let dist_sq = dot(delta, delta);
                if (dist_sq < lp.w * lp.w) {
                    let dist = sqrt(dist_sq);
                    let lc = m3_local_lights.lights[i].color;
                    let atten = 1.0 - (dist / lp.w);
                    let weight = lc.w * atten;
                    var shadow = 1.0;
                    if (weight > 0.004) {
                        shadow = point_light_shadow_visibility(
                            in.world_pos,
                            i,
                            vec3<f32>(0.0, 0.05, 0.0),
                        );
                    }
                    light += lc.rgb * (weight * shadow);
                }
            }
        }
    } else {
        let light_count = min(scene.light_params.x, 16u);
        for (var i = 0u; i < light_count; i = i + 1u) {
            let lp = scene.lights[i].pos;
            if (lp.w > 0.001) {
                let delta = lp.xyz - in.world_pos;
                let dist_sq = dot(delta, delta);
                if (dist_sq < lp.w * lp.w) {
                    let dist = sqrt(dist_sq);
                    let lc = scene.lights[i].color;
                    let atten = 1.0 - (dist / lp.w);
                    let weight = lc.w * atten;
                    var shadow = 1.0;
                    if (weight > 0.004) {
                        shadow = point_light_shadow_visibility(
                            in.world_pos,
                            i,
                            vec3<f32>(0.0, 0.05, 0.0),
                        );
                    }
                    light += lc.rgb * (weight * shadow);
                }
            }
        }
    }

    var color = albedo * clamp(light, vec3<f32>(0.0), vec3<f32>(1.0));
    if (scene.fog.a != 0.0 || scene.fog_height.x != 0.0) {
        color = mix(scene.fog.rgb, color, height_fog_factor(in.clip_position, in.world_pos));
    }
    return scene_out(vec4<f32>(srgb_to_linear(color), 1.0));
}
