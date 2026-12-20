override SCENE_ENCODE_SRGB: bool = false;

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

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let full_dims = vec2<i32>(i32(gtao.viewport_params.x), i32(gtao.viewport_params.y));
    let half_dims = vec2<i32>(i32(gtao.viewport_params.z), i32(gtao.viewport_params.w));
    let half_last = half_dims - vec2<i32>(1);
    let full_px = clamp(vec2<i32>(floor(in.position.xy)), vec2<i32>(0), full_dims - vec2<i32>(1));

    let d_full = textureLoad(t_depth, full_px, 0);
    if (d_full >= 0.99999) {
        discard;
    }
    let z_full = linear_depth(d_full);
    let depth_sigma = max(0.2, z_full * 0.03);
    let inv_two_sigma_sq = 0.5 / (depth_sigma * depth_sigma);

    let scale = vec2<f32>(full_dims) / vec2<f32>(half_dims);
    let h_pos = (vec2<f32>(full_px) + vec2<f32>(0.5)) / scale - vec2<f32>(0.5);
    let h0 = vec2<i32>(floor(h_pos));
    let f = fract(h_pos);
    let bw = array<f32, 4>(
        (1.0 - f.x) * (1.0 - f.y),
        f.x * (1.0 - f.y),
        (1.0 - f.x) * f.y,
        f.x * f.y,
    );
    let offsets = array<vec2<i32>, 4>(
        vec2<i32>(0, 0),
        vec2<i32>(1, 0),
        vec2<i32>(0, 1),
        vec2<i32>(1, 1),
    );

    var ao_sum = 0.0;
    var w_sum = 0.0;
    for (var i = 0; i < 4; i = i + 1) {
        let hp = clamp(h0 + offsets[i], vec2<i32>(0), half_last);
        let hd = textureLoad(t_depth, half_to_full_px(hp, full_dims, half_dims), 0);
        if (hd >= 0.99999) {
            continue;
        }
        let dz = linear_depth(hd) - z_full;
        let w = bw[i] * exp(-(dz * dz) * inv_two_sigma_sq);
        let tap_ao = textureLoad(t_ao, hp, 0).r;
        ao_sum += tap_ao * w;
        w_sum += w;
    }

    var ao = 1.0;
    if (w_sum > 1.0e-5) {
        ao = clamp(ao_sum / w_sum, 0.0, 1.0);
    } else {
        let nearest = clamp(vec2<i32>(round(h_pos)), vec2<i32>(0), half_last);
        ao = textureLoad(t_ao, nearest, 0).r;
    }

    let strength = gtao.ao_params.y;
    let occ = clamp((1.0 - ao) * strength, 0.0, 0.85);
    if (occ <= 0.001) {
        discard;
    }

    var alpha = occ;
    if (SCENE_ENCODE_SRGB) {
        alpha = 1.0 - pow(1.0 - occ, 1.0 / 2.2);
    }
    return vec4<f32>(0.0, 0.0, 0.0, alpha);
}
