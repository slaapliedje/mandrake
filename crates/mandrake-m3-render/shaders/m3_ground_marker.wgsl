@group(1) @binding(0)
var t_markers: texture_2d_array<f32>;

@group(1) @binding(1)
var s_markers: sampler;

struct GroundMarkerVertexInput {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) alpha: f32,
    @location(3) layer: u32,
};

struct GroundMarkerVertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) world_pos: vec3<f32>,
    @location(2) alpha: f32,
    @location(3) @interpolate(flat) layer: u32,
};

@vertex
fn vs_main(in: GroundMarkerVertexInput) -> GroundMarkerVertexOutput {
    var out: GroundMarkerVertexOutput;
    out.clip_position = scene.view_proj * vec4<f32>(in.position, 1.0);
    out.uv = in.uv;
    out.world_pos = in.position;
    out.alpha = in.alpha;
    out.layer = in.layer;
    return out;
}

fn display_srgb_out(rgb_srgb: vec3<f32>, alpha: f32) -> vec4<f32> {
    if (SCENE_ENCODE_SRGB) {
        return vec4<f32>(rgb_srgb, alpha);
    }
    return vec4<f32>(srgb_to_linear(rgb_srgb), alpha);
}

@fragment
fn fs_main(in: GroundMarkerVertexOutput) -> @location(0) vec4<f32> {
    let tex = textureSample(t_markers, s_markers, in.uv, i32(in.layer));
    if (in.uv.x <= 0.0 || in.uv.x >= 1.0 || in.uv.y <= 0.0 || in.uv.y >= 1.0) {
        discard;
    }
    let a = tex.a * in.alpha;
    if (a <= (1.0 / 256.0)) {
        discard;
    }
    let f = height_fog_factor(in.clip_position, in.world_pos);
    return display_srgb_out(tex.rgb, a * f);
}
