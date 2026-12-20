@group(1) @binding(0)
var t_sest: texture_2d_array<f32>;

@group(1) @binding(1)
var s_clamp: sampler;

@group(1) @binding(2)
var s_repeat: sampler;

struct SelectionVertexInput {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) layer: u32,
};

struct SelectionVertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) world_pos: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) @interpolate(flat) layer: u32,
};

@vertex
fn vs_main(in: SelectionVertexInput) -> SelectionVertexOutput {
    var out: SelectionVertexOutput;
    out.clip_position = scene.view_proj * vec4<f32>(in.position, 1.0);
    out.uv = in.uv;
    out.world_pos = in.position;
    out.color = in.color;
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
fn fs_ring(in: SelectionVertexOutput) -> @location(0) vec4<f32> {
    let tex = textureSample(t_sest, s_clamp, in.uv, i32(in.layer));
    if (in.uv.x <= 0.0 || in.uv.x >= 1.0 || in.uv.y <= 0.0 || in.uv.y >= 1.0) {
        discard;
    }
    let a = tex.a * in.color.a;
    if (a <= (1.0 / 256.0)) {
        discard;
    }
    let f = height_fog_factor(in.clip_position, in.world_pos);
    return display_srgb_out(tex.rgb * in.color.rgb, a * f);
}

@fragment
fn fs_column(in: SelectionVertexOutput) -> @location(0) vec4<f32> {
    let tex = textureSample(t_sest, s_repeat, in.uv, i32(in.layer));
    let a = tex.a * in.color.a;
    if (a <= (1.0 / 256.0)) {
        discard;
    }
    let f = height_fog_factor(in.clip_position, in.world_pos);
    return display_srgb_out(tex.rgb * in.color.rgb, a * f);
}
