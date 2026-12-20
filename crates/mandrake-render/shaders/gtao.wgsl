struct GtaoUniforms {
    inv_proj: mat4x4<f32>,
    proj_params: vec4<f32>,
    ao_params: vec4<f32>,
    viewport_params: vec4<f32>,
    quality_params: vec4<u32>,
};

@group(0) @binding(0)
var<uniform> gtao: GtaoUniforms;

@group(0) @binding(1)
var t_depth: texture_depth_2d;

struct VsOut {
    @builtin(position) position: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    let p = vec2<f32>(f32((idx << 1u) & 2u), f32(idx & 2u));
    var out: VsOut;
    out.position = vec4<f32>(p * 2.0 - vec2<f32>(1.0), 0.0, 1.0);
    return out;
}

const PI: f32 = 3.14159265;
const HALF_PI: f32 = 1.57079633;

fn half_to_full_px(half_px: vec2<i32>, full_dims: vec2<i32>, half_dims: vec2<i32>) -> vec2<i32> {
    let scale = vec2<f32>(full_dims) / vec2<f32>(half_dims);
    return clamp(
        vec2<i32>(floor((vec2<f32>(half_px) + vec2<f32>(0.5)) * scale)),
        vec2<i32>(0),
        full_dims - vec2<i32>(1),
    );
}

fn view_pos_at_px(px: vec2<i32>, depth: f32, full_dims: vec2<i32>) -> vec3<f32> {
    let uv = (vec2<f32>(px) + vec2<f32>(0.5)) / vec2<f32>(full_dims);
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let view_h = gtao.inv_proj * vec4<f32>(ndc, depth, 1.0);
    return view_h.xyz / view_h.w;
}

fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

fn reconstruct_view_normal(
    center_px: vec2<i32>,
    center_pos: vec3<f32>,
    center_d: f32,
    full_dims: vec2<i32>,
) -> vec3<f32> {
    let last = full_dims - vec2<i32>(1);
    let px_l = clamp(center_px + vec2<i32>(-1, 0), vec2<i32>(0), last);
    let px_r = clamp(center_px + vec2<i32>(1, 0), vec2<i32>(0), last);
    let px_u = clamp(center_px + vec2<i32>(0, -1), vec2<i32>(0), last);
    let px_d = clamp(center_px + vec2<i32>(0, 1), vec2<i32>(0), last);

    let dl = textureLoad(t_depth, px_l, 0);
    let dr = textureLoad(t_depth, px_r, 0);
    let du = textureLoad(t_depth, px_u, 0);
    let dd = textureLoad(t_depth, px_d, 0);

    let pos_l = view_pos_at_px(px_l, dl, full_dims);
    let pos_r = view_pos_at_px(px_r, dr, full_dims);
    let pos_u = view_pos_at_px(px_u, du, full_dims);
    let pos_d = view_pos_at_px(px_d, dd, full_dims);

    // Choose the neighbor side with the smaller depth discontinuity to avoid edge bleeding.
    let use_r = dr < 0.99999 && (dl >= 0.99999 || abs(dr - center_d) < abs(center_d - dl));
    let use_d = dd < 0.99999 && (du >= 0.99999 || abs(dd - center_d) < abs(center_d - du));
    let dx = select(center_pos - pos_l, pos_r - center_pos, use_r);
    let dy = select(center_pos - pos_u, pos_d - center_pos, use_d);

    let cross_n = cross(dy, dx);
    let len_sq = dot(cross_n, cross_n);
    if (len_sq < 1.0e-12) {
        return vec3<f32>(0.0, 0.0, 0.0);
    }
    return cross_n * inverseSqrt(len_sq);
}

fn integrate_arc(h1: f32, h2: f32, n_angle: f32, cos_n: f32, sin_n: f32) -> f32 {
    let v1 = 0.25 * (-cos(2.0 * h1 - n_angle) + cos_n + 2.0 * h1 * sin_n);
    let v2 = 0.25 * (-cos(2.0 * h2 + n_angle) + cos_n - 2.0 * h2 * sin_n);
    return v1 + v2;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) f32 {
    let num_dirs = gtao.quality_params.x;
    let num_steps = gtao.quality_params.y;
    if (num_dirs == 0u || num_steps == 0u) {
        return 1.0;
    }

    let full_dims = vec2<i32>(i32(gtao.viewport_params.x), i32(gtao.viewport_params.y));
    let half_dims = vec2<i32>(i32(gtao.viewport_params.z), i32(gtao.viewport_params.w));
    let half_px = clamp(vec2<i32>(floor(in.position.xy)), vec2<i32>(0), half_dims - vec2<i32>(1));
    let center_px = half_to_full_px(half_px, full_dims, half_dims);

    let center_d = textureLoad(t_depth, center_px, 0);
    if (center_d >= 0.99999) {
        return 1.0;
    }

    let view_pos = view_pos_at_px(center_px, center_d, full_dims);
    let z_dist = -view_pos.z;
    let fade_start = gtao.ao_params.z;
    let fade_end = gtao.ao_params.w;
    if (z_dist <= 1.0e-4 || z_dist >= fade_end) {
        return 1.0;
    }
    let fade = 1.0 - smoothstep(fade_start, fade_end, z_dist);

    var normal = reconstruct_view_normal(center_px, view_pos, center_d, full_dims);
    if (dot(normal, normal) < 0.5) {
        return 1.0;
    }
    let view_dir = normalize(-view_pos);
    if (dot(normal, view_dir) < 0.0) {
        normal = -normal;
    }

    let world_radius = gtao.ao_params.x;
    let inv_falloff_span = 1.0 / max(world_radius * 0.75, 1.0e-4);
    let r_px = clamp(
        world_radius * gtao.proj_params.y / z_dist * 0.5 * gtao.viewport_params.y,
        2.5,
        96.0,
    );
    let sample_origin = view_pos + normal * (0.0012 * z_dist);

    let phi_0 = ign(vec2<f32>(half_px)) * PI;
    let step_jitter = ign(vec2<f32>(half_px) + vec2<f32>(17.0, 31.0));

    var vis_sum = 0.0;
    var weight_sum = 0.0;
    let f_dirs = f32(num_dirs);
    let f_steps = f32(num_steps);

    for (var slice = 0u; slice < num_dirs; slice = slice + 1u) {
        let phi = phi_0 + (f32(slice) / f_dirs) * PI;
        let dir_px = vec2<f32>(cos(phi), sin(phi));
        let dir_ndc = vec2<f32>(dir_px.x, -dir_px.y);

        let ortho_dir = vec3<f32>(dir_ndc.x, dir_ndc.y, 0.0);
        let slice_dir_raw = ortho_dir - view_dir * dot(ortho_dir, view_dir);
        let slice_len = length(slice_dir_raw);
        let slice_dir = select(
            ortho_dir,
            slice_dir_raw / max(slice_len, 1.0e-5),
            slice_len > 1.0e-5,
        );
        let slice_normal = normalize(cross(slice_dir, view_dir));

        let proj_n = normal - slice_normal * dot(normal, slice_normal);
        let proj_n_len = length(proj_n);
        if (proj_n_len < 1.0e-5) {
            continue;
        }
        let n_unit = proj_n / proj_n_len;
        let cos_n = clamp(dot(n_unit, view_dir), -1.0, 1.0);
        let sin_n = dot(n_unit, slice_dir);
        let n_angle = atan2(sin_n, cos_n);

        let init_cos_1 = -sin(n_angle);
        let init_cos_2 = sin(n_angle);
        var max_cos_1 = init_cos_1;
        var max_cos_2 = init_cos_2;

        for (var step_idx = 0u; step_idx < num_steps; step_idx = step_idx + 1u) {
            let s = (f32(step_idx) + 0.15 + 0.70 * step_jitter) / f_steps;
            let step_dist = max(pow(s, 1.65) * r_px, 1.0);
            let off = vec2<i32>(round(dir_px * step_dist));
            if (off.x == 0 && off.y == 0) {
                continue;
            }

            let sp1 = center_px + off;
            if (sp1.x >= 0 && sp1.y >= 0 && sp1.x < full_dims.x && sp1.y < full_dims.y) {
                let sd1 = textureLoad(t_depth, sp1, 0);
                if (sd1 < 0.99999) {
                    let delta1 = view_pos_at_px(sp1, sd1, full_dims) - sample_origin;
                    let d_sq1 = dot(delta1, delta1);
                    if (d_sq1 > 1.0e-6) {
                        let dist1 = sqrt(d_sq1);
                        let falloff1 = clamp((world_radius - dist1) * inv_falloff_span, 0.0, 1.0);
                        if (falloff1 > 0.0) {
                            let cos_h1 = clamp(dot(delta1, view_dir) / dist1, -1.0, 1.0);
                            max_cos_1 = max(max_cos_1, mix(init_cos_1, cos_h1, falloff1));
                        }
                    }
                }
            }

            let sp2 = center_px - off;
            if (sp2.x >= 0 && sp2.y >= 0 && sp2.x < full_dims.x && sp2.y < full_dims.y) {
                let sd2 = textureLoad(t_depth, sp2, 0);
                if (sd2 < 0.99999) {
                    let delta2 = view_pos_at_px(sp2, sd2, full_dims) - sample_origin;
                    let d_sq2 = dot(delta2, delta2);
                    if (d_sq2 > 1.0e-6) {
                        let dist2 = sqrt(d_sq2);
                        let falloff2 = clamp((world_radius - dist2) * inv_falloff_span, 0.0, 1.0);
                        if (falloff2 > 0.0) {
                            let cos_h2 = clamp(dot(delta2, view_dir) / dist2, -1.0, 1.0);
                            max_cos_2 = max(max_cos_2, mix(init_cos_2, cos_h2, falloff2));
                        }
                    }
                }
            }
        }

        let h1_unocc = n_angle + HALF_PI;
        let h2_unocc = HALF_PI - n_angle;
        let h1 = clamp(acos(clamp(max_cos_1, -1.0, 1.0)), max(n_angle - HALF_PI, 0.0), h1_unocc);
        let h2 = clamp(acos(clamp(max_cos_2, -1.0, 1.0)), max(-n_angle - HALF_PI, 0.0), h2_unocc);
        let unocc_arc = max(integrate_arc(h1_unocc, h2_unocc, n_angle, cos_n, sin_n), 1.0e-4);
        let slice_vis = clamp(integrate_arc(h1, h2, n_angle, cos_n, sin_n) / unocc_arc, 0.0, 1.0);
        vis_sum += proj_n_len * slice_vis;
        weight_sum += proj_n_len;
    }

    if (weight_sum < 1.0e-4) {
        return 1.0;
    }
    let raw_ao = clamp(vis_sum / weight_sum, 0.0, 1.0);
    return mix(1.0, raw_ao, fade);
}
