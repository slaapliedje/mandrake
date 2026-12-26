fn vertex_grid(uv: vec2<f32>) -> vec2<f32> {
    let dims = vec2<f32>(textureDimensions(t_floor)) - vec2<f32>(1.0);
    return round(uv * dims * 2.0) * 0.5;
}

@vertex
fn vs_bed(in: VertexInput) -> WaterVertexOutput {
    return water_vertex(in.position, in.uv, grid_info(vertex_grid(in.uv)));
}

@vertex
fn vs_bed_detail(in: DetailVertexInput) -> WaterDetailVertexOutput {
    let base = water_vertex(in.position, in.uv, grid_info(vertex_grid(in.uv)));
    var out: WaterDetailVertexOutput;
    out.clip_position = base.clip_position;
    out.uv = base.uv;
    out.affine = base.affine;
    out.world_pos = base.world_pos;
    out.level = base.level;
    out.coord0 = in.coord0;
    out.coord1 = in.coord1;
    out.coord2 = in.coord2;
    out.layers = in.layers;
    out.weights = in.weights.xyz;
    return out;
}
