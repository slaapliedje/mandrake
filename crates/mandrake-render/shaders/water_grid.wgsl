struct WaterUniforms {
    grid: vec4<f32>,
    wobble: vec4<f32>,
    phase: vec4<f32>,
    absorb: vec4<f32>,
    water_color: vec4<f32>,
    surface: vec4<f32>,
    light: vec4<f32>,
    light_color: vec4<f32>,
    falloff: vec4<f32>,
    extinction: vec4<f32>,
    backscatter: vec4<f32>,
    particle: vec4<f32>,
    refraction: vec4<f32>,
    ripple: vec4<f32>,
    wet: vec4<f32>,
    fft: vec4<f32>,
    cascades: array<vec4<f32>, 3>,
    gust: vec4<f32>,
    spectrum: vec4<f32>,
    fetch: vec4<f32>,
    glint: vec4<f32>,
    reflection: vec4<f32>,
    reflection_extra: vec4<f32>,
    selective_absorption: vec4<f32>,
    optics: vec4<f32>,
    flow_foam: vec4<f32>,
    swell_wave: vec4<f32>,
};

const WATER_G: f32 = 9.81;
const WATER_TAU: f32 = 6.28318530718;
const FETCH_LOG2_MAX: f32 = 8.0056245;

@group(3) @binding(0)
var<uniform> water: WaterUniforms;

@group(3) @binding(1)
var t_floor: texture_2d<f32>;

fn grid_info(cr: vec2<f32>) -> vec4<f32> {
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

fn water_vertex(position: vec3<f32>, uv: vec2<f32>, info: vec4<f32>) -> WaterVertexOutput {
    var out: WaterVertexOutput;
    out.clip_position = scene.view_proj * vec4<f32>(position, 1.0);
    out.uv = uv;
    out.world_pos = position;
    out.affine = vec3<f32>(uv * out.clip_position.w, out.clip_position.w);
    out.level = info.yz;
    return out;
}
