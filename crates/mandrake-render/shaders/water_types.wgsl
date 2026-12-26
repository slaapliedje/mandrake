struct WaterVertexOutput {
    @invariant @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) affine: vec3<f32>,
    @location(2) world_pos: vec3<f32>,
    @location(3) level: vec2<f32>,
};

struct WaterDetailVertexOutput {
    @invariant @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) affine: vec3<f32>,
    @location(2) world_pos: vec3<f32>,
    @location(3) level: vec2<f32>,
    @location(4) coord0: vec2<f32>,
    @location(5) coord1: vec2<f32>,
    @location(6) coord2: vec2<f32>,
    @location(7) @interpolate(flat) layers: u32,
    @location(8) weights: vec3<f32>,
};

const WATER_EPSILON: f32 = 0.0078125;
const SHORE_BAND: f32 = 0.15;

fn surface_missing(in: WaterVertexOutput) -> bool {
    return in.level.y < 0.999;
}

fn under_water(in: WaterVertexOutput) -> bool {
    return in.level.y > 0.999 && in.level.x > in.world_pos.y + WATER_EPSILON;
}
