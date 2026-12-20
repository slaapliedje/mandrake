struct SsrPackUniforms {
    dims: vec4<i32>,
    flags: vec4<u32>,
};

@group(0) @binding(0)
var<uniform> ssr_u: SsrPackUniforms;

@group(0) @binding(1)
var t_src_color: texture_2d<f32>;

@group(0) @binding(2)
var t_src_depth: texture_depth_2d;

@group(0) @binding(3)
var s_depth_nearest: sampler;

@vertex
fn vs_ssr_pack(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn ssr_srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((max(c, vec3<f32>(0.0)) + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_ssr_pack(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let hpx = vec2<i32>(floor(frag.xy));
    let full_dims_f = max(vec2<f32>(ssr_u.dims.xy), vec2<f32>(1.0));
    let full_last = max(ssr_u.dims.xy - vec2<i32>(1), vec2<i32>(0));
    let base = hpx * 2;
    let decode = ssr_u.flags.x != 0u;

    var rgb_sum = vec3<f32>(0.0);
    var d_min = 2.0;
    var count = 0.0;

    for (var dy = 0; dy < 2; dy++) {
        for (var dx = 0; dx < 2; dx++) {
            let px = clamp(base + vec2<i32>(dx, dy), vec2<i32>(0), full_last);
            let c = textureLoad(t_src_color, px, 0);
            let d_uv = (vec2<f32>(px) + vec2<f32>(0.5)) / full_dims_f;
            let d = textureSampleLevel(t_src_depth, s_depth_nearest, d_uv, 0);
            if (c.a >= 0.5 && d < 0.99995) {
                let lin = select(max(c.rgb, vec3<f32>(0.0)), ssr_srgb_to_linear(c.rgb), decode);
                rgb_sum += lin;
                d_min = min(d_min, d);
                count += 1.0;
            }
        }
    }

    if (count <= 0.0) {
        return vec4<f32>(0.0, 0.0, 0.0, -1.0);
    }
    return vec4<f32>(rgb_sum / count, max(1.0 - d_min, 1.0e-6));
}
