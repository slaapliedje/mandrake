struct PointShadowFaceUniforms {
    light_view_proj: mat4x4<f32>,
    light_origin_radius: vec4<f32>,
    params: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> face: PointShadowFaceUniforms;

@group(1) @binding(0)
var t_diffuse: texture_2d<f32>;

@group(1) @binding(1)
var s_diffuse: sampler;

const SELF_EMITTER_CULL_RADIUS: f32 = 0.45;
const SELF_EMITTER_CULL_MAX_DY: f32 = 2.5;
const ALPHA_CUTOFF: f32 = 0.5;

struct TerrainVertexInput {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) cell_flags: u32,
};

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

struct AlphaVertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
};

fn should_cull_instance(inst_origin: vec3<f32>, tint_alpha: f32) -> bool {
    if (tint_alpha < ALPHA_CUTOFF) {
        return true;
    }
    let delta = inst_origin - face.light_origin_radius.xyz;
    let horiz_sq = delta.x * delta.x + delta.z * delta.z;
    return horiz_sq < SELF_EMITTER_CULL_RADIUS * SELF_EMITTER_CULL_RADIUS
        && abs(delta.y) < SELF_EMITTER_CULL_MAX_DY;
}

@vertex
fn vs_terrain(in: TerrainVertexInput) -> @builtin(position) vec4<f32> {
    return face.light_view_proj * vec4<f32>(in.position, 1.0);
}

@vertex
fn vs_opaque(in: VertexInput, inst: InstanceInput) -> @builtin(position) vec4<f32> {
    if (should_cull_instance(inst.model_col3.xyz, inst.tint.a)) {
        return vec4<f32>(0.0, 0.0, -1.0, 1.0);
    }
    let model_matrix = mat4x4<f32>(
        inst.model_col0,
        inst.model_col1,
        inst.model_col2,
        inst.model_col3,
    );
    let world_pos = model_matrix * vec4<f32>(in.position, 1.0);
    return face.light_view_proj * world_pos;
}

@vertex
fn vs_alpha(in: VertexInput, inst: InstanceInput) -> AlphaVertexOutput {
    var out: AlphaVertexOutput;
    if (should_cull_instance(inst.model_col3.xyz, inst.tint.a)) {
        out.clip_position = vec4<f32>(0.0, 0.0, -1.0, 1.0);
        out.uv = vec2<f32>(0.0);
        out.alpha = 0.0;
        return out;
    }
    let model_matrix = mat4x4<f32>(
        inst.model_col0,
        inst.model_col1,
        inst.model_col2,
        inst.model_col3,
    );
    let world_pos = model_matrix * vec4<f32>(in.position, 1.0);
    out.clip_position = face.light_view_proj * world_pos;
    out.uv = in.uv;
    out.alpha = in.alpha * inst.tint.a;
    return out;
}

@fragment
fn fs_alpha(in: AlphaVertexOutput) {
    let tex = textureSample(t_diffuse, s_diffuse, in.uv);
    if (tex.a * in.alpha < ALPHA_CUTOFF) {
        discard;
    }
}
