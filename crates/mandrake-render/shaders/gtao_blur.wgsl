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

@group(0) @binding(2)
var t_ao: texture_2d<f32>;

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

fn half_to_full_px(half_px: vec2<i32>, full_dims: vec2<i32>, half_dims: vec2<i32>) -> vec2<i32> {
    let scale = vec2<f32>(full_dims) / vec2<f32>(half_dims);
    return clamp(
        vec2<i32>(floor((vec2<f32>(half_px) + vec2<f32>(0.5)) * scale)),
        vec2<i32>(0),
        full_dims - vec2<i32>(1),
    );
}

fn linear_depth(d: f32) -> f32 {
    let near = gtao.proj_params.z;
    let far = gtao.proj_params.w;
    return (near * far) / max(far - d * (far - near), 1.0e-5);
}

fn bilateral_blur(frag_pos: vec4<f32>, axis: vec2<i32>) -> f32 {
    let full_dims = vec2<i32>(i32(gtao.viewport_params.x), i32(gtao.viewport_params.y));
    let half_dims = vec2<i32>(i32(gtao.viewport_params.z), i32(gtao.viewport_params.w));
    let half_last = half_dims - vec2<i32>(1);
    let center_half = clamp(vec2<i32>(floor(frag_pos.xy)), vec2<i32>(0), half_last);
    let center_full = half_to_full_px(center_half, full_dims, half_dims);

    let center_d = textureLoad(t_depth, center_full, 0);
    if (center_d >= 0.99999) {
        return 1.0;
    }
    let center_z = linear_depth(center_d);
    let depth_sigma = max(0.25, center_z * 0.03);
    let inv_two_sigma_sq = 0.5 / (depth_sigma * depth_sigma);

    var ao_sum = 0.0;
    var w_sum = 0.0;
    let weights = array<f32, 5>(0.0625, 0.25, 0.375, 0.25, 0.0625);

    for (var i = -2; i <= 2; i = i + 1) {
        let tap_half = clamp(center_half + axis * i, vec2<i32>(0), half_last);
        let tap_full = half_to_full_px(tap_half, full_dims, half_dims);
        let tap_d = textureLoad(t_depth, tap_full, 0);
        if (tap_d >= 0.99999) {
            continue;
        }
        let tap_z = linear_depth(tap_d);
        let dz = tap_z - center_z;
        let w = weights[i + 2] * exp(-(dz * dz) * inv_two_sigma_sq);
        let tap_ao = textureLoad(t_ao, tap_half, 0).r;
        ao_sum += tap_ao * w;
        w_sum += w;
    }

    if (w_sum <= 1.0e-5) {
        return textureLoad(t_ao, center_half, 0).r;
    }
    return clamp(ao_sum / w_sum, 0.0, 1.0);
}

@fragment
fn fs_blur_h(in: VsOut) -> @location(0) f32 {
    return bilateral_blur(in.position, vec2<i32>(1, 0));
}

@fragment
fn fs_blur_v(in: VsOut) -> @location(0) f32 {
    return bilateral_blur(in.position, vec2<i32>(0, 1));
}
