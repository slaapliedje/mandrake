struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) cell_flags: u32,
};

struct DetailVertexInput {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) cell_flags: u32,
    @location(3) coord0: vec2<f32>,
    @location(4) coord1: vec2<f32>,
    @location(5) coord2: vec2<f32>,
    @location(6) layers: u32,
    @location(7) weights: vec4<f32>,
};
