struct RippleUniforms {
    region: vec4<f32>,
    wave: vec4<f32>,
    count: vec4<u32>,
    disturbances: array<vec4<f32>, 32>,
    disturbances_vel: array<vec4<f32>, 32>,
};

@group(0) @binding(0)
var<uniform> u: RippleUniforms;

@group(0) @binding(1)
var t_state: texture_2d<f32>;

@group(0) @binding(2)
var t_floor: texture_2d<f32>;

@vertex
fn vs_ripple(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn floor_info(cr: vec2<f32>) -> vec4<f32> {
    let dims = vec2<i32>(textureDimensions(t_floor));
    let last = dims - vec2<i32>(1);
    let c = clamp(cr, vec2<f32>(0.0), vec2<f32>(last));
    let i = vec2<i32>(floor(c));
    let f = c - floor(c);
    let h00 = textureLoad(t_floor, clamp(i, vec2<i32>(0), last), 0);
    let h10 = textureLoad(t_floor, clamp(i + vec2<i32>(1, 0), vec2<i32>(0), last), 0);
    let h01 = textureLoad(t_floor, clamp(i + vec2<i32>(0, 1), vec2<i32>(0), last), 0);
    let h11 = textureLoad(t_floor, clamp(i + vec2<i32>(1, 1), vec2<i32>(0), last), 0);
    return mix(mix(h00, h10, f.x), mix(h01, h11, f.x), f.y);
}

fn state(p: vec2<i32>) -> vec4<f32> {
    let last = vec2<i32>(textureDimensions(t_state)) - vec2<i32>(1);
    return textureLoad(t_state, clamp(p, vec2<i32>(0), last), 0);
}

@fragment
fn fs_ripple(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(floor(frag.xy));
    let here = state(p);
    let s_px = state(p + vec2<i32>(1, 0));
    let s_mx = state(p - vec2<i32>(1, 0));
    let s_py = state(p + vec2<i32>(0, 1));
    let s_my = state(p - vec2<i32>(0, 1));

    let h = here.x;
    let lap_h = s_px.x + s_mx.x + s_py.x + s_my.x - 4.0 * h;
    let lap_b = s_px.z + s_mx.z + s_py.z + s_my.z - 4.0 * here.z;
    let lap_a = s_px.w + s_mx.w + s_py.w + s_my.w - 4.0 * here.w;

    let cr = u.region.xy + (vec2<f32>(p) + vec2<f32>(0.5)) / u.region.z;
    let info = floor_info(cr);
    let depth = select(0.0, info.y - info.x, info.z > 0.999);
    if (depth <= 0.0) {
        return vec4<f32>(0.0);
    }

    let c2 = min(u.wave.x * max(depth, 0.0), u.wave.y);
    var next_h = (2.0 * h - here.y + c2 * lap_h) * u.wave.z;
    var next_b = max(here.z + 0.12 * lap_b, 0.0) * u.wave.w;
    var next_a = max(here.w + 0.08 * lap_a, 0.0) * 0.97716;

    for (var i = 0u; i < min(u.count.x, 32u); i++) {
        let d = u.disturbances[i];
        let dv = u.disturbances_vel[i];
        let rad = max(d.w, 1.0e-3);
        let rel = (cr - d.xy) / rad;
        let r2 = dot(rel, rel);
        if (r2 < 1.0) {
            let w = 1.0 - r2;
            let w2 = w * w;
            let vel_len = length(dv.xy);
            if (vel_len > 1.0e-4) {
                let dir = dv.xy / vel_len;
                let along = dot(rel, dir);
                let dipole = 2.6 * along * w2;
                let ring = 0.22 * (1.0 - 4.0 * r2) * w2;
                next_h += d.z * (dipole + ring);
                let stern_bias = clamp(1.0 - 0.35 * along, 0.45, 1.35);
                next_b += dv.z * w2 * stern_bias;
            } else {
                let splash_ring = (1.0 - 2.6 * r2) * w2;
                next_h += d.z * splash_ring;
                next_b += dv.z * w2;
                next_a += dv.w * w2;
            }
        }
    }

    next_b = clamp(next_b, 0.0, 2.0);
    next_a = clamp(next_a, 0.0, 2.0);
    return vec4<f32>(next_h, h, next_b, next_a);
}
